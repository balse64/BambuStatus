use std::{net::IpAddr, time::Duration};

use anyhow::{Context, Result, ensure};
use bytes::BytesMut;
use openssl::{nid::Nid, sha::sha256, x509::X509};
use rumqttc::{Connect, ConnectReturnCode, Packet, QoS, Subscribe, SubscribeReasonCode, mqttbytes};
use secrecy::{ExposeSecret, SecretString};
use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::mpsc::{UnboundedReceiver, UnboundedSender},
    time::{sleep, timeout},
};
use tokio_native_tls::{TlsConnector, TlsStream, native_tls};

use crate::{
    cloud::{LAN_PORT, Update, wallet},
    i18n::Text,
    status::{Printer, Status},
};

const KEY: &str = "de.bambustatus.Monitor.LAN";
const LIMIT: usize = 1024 * 1024;

/// Credentials for one printer, bound to its cloud identity and TLS certificate.
#[derive(Clone)]
pub(crate) struct Access {
    pub(crate) ip: IpAddr,
    pub(crate) printer: Printer,
    pub(crate) code: SecretString,
    pub(crate) pin: Vec<u8>,
}

impl Access {
    /// Starts pairing the selected printer at the supplied address with its LAN code.
    pub(crate) fn new(ip: IpAddr, printer: Printer, code: SecretString) -> Self {
        Self {
            ip,
            printer,
            code,
            pin: Vec::new(),
        }
    }

    fn encode(&self) -> SecretString {
        let digest = gtk::glib::base64_encode(&self.pin);
        format!(
            "{}\n{}\n{}\n{}",
            self.printer.dev_id,
            digest,
            self.code.expose_secret(),
            self.printer.name
        )
        .into()
    }

    fn decode(ip: IpAddr, data: &SecretString) -> Option<Self> {
        let mut fields = data.expose_secret().splitn(4, '\n');
        let dev_id = fields.next()?.to_owned();
        let pin = gtk::glib::base64_decode(fields.next()?);
        let code = fields.next()?.into();
        let name = fields.next()?.to_owned();
        (pin.len() == 32).then_some(Self {
            ip,
            printer: Printer {
                dev_id,
                name,
                online: true,
            },
            code,
            pin,
        })
    }
}

async fn send(stream: &mut TlsStream<TcpStream>, packet: Packet) -> Result<()> {
    let mut buffer = BytesMut::new();
    packet.write(&mut buffer, LIMIT)?;
    stream.write_all(&buffer).await?;
    Ok(())
}

async fn receive(stream: &mut TlsStream<TcpStream>, buffer: &mut BytesMut) -> Result<Packet> {
    loop {
        match Packet::read(buffer, LIMIT) {
            Ok(packet) => return Ok(packet),
            Err(mqttbytes::Error::InsufficientBytes(_)) => {
                ensure!(stream.read_buf(buffer).await? > 0, "Disconnected")
            }
            Err(error) => return Err(error.into()),
        }
    }
}

async fn subscribe(access: &mut Access, topic: &str) -> Result<(TlsStream<TcpStream>, BytesMut)> {
    // Bambu issues certificates for serial numbers, not IP addresses. Check the
    // selected serial on pairing and pin the leaf before sending any credentials.
    let connector = native_tls::TlsConnector::builder()
        .danger_accept_invalid_certs(true)
        .danger_accept_invalid_hostnames(true)
        .build()?;
    let tcp = TcpStream::connect((access.ip, LAN_PORT)).await?;
    let mut stream = TlsConnector::from(connector)
        .connect(&access.ip.to_string(), tcp)
        .await?;
    let der = stream
        .get_ref()
        .peer_certificate()?
        .context("Missing certificate")?
        .to_der()?;
    let cert = X509::from_der(&der)?;
    let serial = cert
        .subject_name()
        .entries_by_nid(Nid::COMMONNAME)
        .next()
        .context("Missing serial")?;
    ensure!(
        serial.data().as_slice() == access.printer.dev_id.as_bytes(),
        "Wrong printer"
    );
    let pin = sha256(&der);
    ensure!(
        access.pin.is_empty() || access.pin == pin,
        "Certificate changed"
    );
    access.pin = pin.to_vec();
    let mut connect = Connect::new(format!("bs-local-{}", std::process::id()));
    connect.keep_alive = 60;
    connect.set_login("bblp", access.code.expose_secret());
    send(&mut stream, Packet::Connect(connect)).await?;
    let mut buffer = BytesMut::new();
    ensure!(
        matches!(receive(&mut stream,&mut buffer).await?,Packet::ConnAck(ack) if ack.code==ConnectReturnCode::Success),
        "Access denied"
    );
    let mut sub = Subscribe::new(topic, QoS::AtMostOnce);
    sub.pkid = 1;
    send(&mut stream, Packet::Subscribe(sub)).await?;
    ensure!(
        matches!(receive(&mut stream,&mut buffer).await?,Packet::SubAck(ack) if matches!(ack.return_codes.as_slice(),[SubscribeReasonCode::Success(_)])),
        "Subscription refused"
    );
    Ok((stream, buffer))
}

async fn monitor(
    access: &mut Access,
    tx: &UnboundedSender<Update>,
    pairing: &mut bool,
) -> Result<()> {
    let topic = format!("device/{}/report", access.printer.dev_id);
    let (mut stream, mut buffer) =
        timeout(Duration::from_secs(8), subscribe(access, &topic)).await??;
    let mut status = Status::local_report();
    let mut first = true;
    let mut last = tokio::time::Instant::now();
    loop {
        let packet = tokio::time::timeout_at(
            last + Duration::from_secs(25),
            receive(&mut stream, &mut buffer),
        )
        .await??;
        let Packet::Publish(report) = packet else {
            continue;
        };
        if report.topic != topic || report.retain {
            continue;
        }
        let data: Value = serde_json::from_slice(&report.payload)?;
        if !data["print"].is_object() {
            continue;
        }
        let changed = status.apply(&data["print"]);
        if status.gcode_state.is_empty() {
            continue;
        }
        last = tokio::time::Instant::now();
        if *pairing {
            if wallet(KEY, "store", Some(&access.encode())).await.is_err() {
                tx.send(Update::TemporarySession).ok();
            }
            *pairing = false;
        }
        if first {
            let _ = tx.send(Update::Camera(Some(access.clone())));
            first = false;
        }
        if changed {
            tx.send(Update::Local(
                access.printer.dev_id.clone(),
                Some(status.clone()),
            ))
            .ok();
        }
    }
}

/// Keeps one read-only MQTT subscription alive and releases the display to cloud on timeout.
pub(crate) async fn run(
    ip: IpAddr,
    mut actions: UnboundedReceiver<Option<Access>>,
    tx: UnboundedSender<Update>,
) {
    let mut current = wallet(KEY, "lookup", None)
        .await
        .ok()
        .flatten()
        .and_then(|value| Access::decode(ip, &value));
    let mut pairing = false;
    loop {
        if let Some(access) = current.as_mut() {
            let id = access.printer.dev_id.clone();
            let session = async {
                loop {
                    let _ = monitor(access, &tx, &mut pairing).await;
                    let _ = tx.send(Update::Local(id.clone(), None));
                    let _ = tx.send(Update::Camera(None));
                    if pairing {
                        break;
                    }
                    sleep(Duration::from_secs(15)).await;
                }
            };
            tokio::select! {
                ()=session => {
                    let _=tx.send(Update::Pairing(Text::LanFailed));
                    current=None;
                    continue
                }
                next=actions.recv()=> {
                    let _=tx.send(Update::Local(id,None));
                    let Some(next)=next else {return};
                    current=next;
                }
            }
        } else {
            let Some(next) = actions.recv().await else {
                return;
            };
            current = next;
        }
        let _ = tx.send(Update::Camera(None));
        pairing = current.is_some();
        if !pairing && wallet(KEY, "clear", None).await.is_err() {
            let _ = tx.send(Update::Pairing(Text::Wallet));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wallet_round_trip_requires_a_pin() {
        let mut a = Access::new(
            IpAddr::from([127, 0, 0, 1]),
            Printer {
                dev_id: "mock".into(),
                name: "Test".into(),
                online: true,
            },
            SecretString::default(),
        );
        assert!(Access::decode(a.ip, &a.encode()).is_none());
        a.pin = vec![7; 32];
        let restored = Access::decode(a.ip, &a.encode()).expect("stored pairing");
        assert!(restored.printer == a.printer && restored.pin == a.pin);
    }
}

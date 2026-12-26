use crate::i18n::Text;
use std::{net::IpAddr, process::Stdio, time::Duration};

use reqwest::{Client, Response, StatusCode};
use rumqttc::{AsyncClient, Event, Incoming, MqttOptions, QoS, TlsConfiguration, Transport};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use serde_json::{Value, json};
use thiserror::Error;
use tokio::{
    io::AsyncWriteExt,
    process::Command,
    sync::mpsc::{UnboundedReceiver, UnboundedSender},
    time::{sleep, timeout},
};

use crate::{
    settings::Language,
    status::{Printer, Status},
};

const API: &str = "https://api.bambulab.com/v1";
const KEY: &str = crate::APP_ID;
pub(crate) const LAN_PORT: u16 = 8883;

pub(crate) enum Action {
    Code(String),
    Login(String, SecretString),
    Logout,
    Pair(IpAddr, Printer, SecretString),
    Disable,
}

pub(crate) enum Update {
    TemporarySession,
    Message(Message),
    Devices(Vec<Printer>),
    Report(usize, Status),
    SignedOut,
    CloudExpired,
    Tray(bool),
    Show,
    Quit,
    Lan(bool),
    Local(String, Option<Status>),
    Pairing(Text),
    Camera(Option<crate::lan::Access>),
}

/// A cloud operation failure that can be presented in the selected UI language.
#[derive(Clone, Copy, Debug, Error)]
#[error("{}", self.description(Language::English))]
pub(crate) enum Failure {
    Network,
    Auth,
    Format,
    Wallet,
    Broker,
    Empty,
}

impl Failure {
    fn description(self, lang: Language) -> &'static str {
        match self {
            Self::Network => lang.text(Text::Network),
            Self::Auth => lang.text(Text::Auth),
            Self::Format => lang.text(Text::Format),
            Self::Wallet => lang.text(Text::Wallet),
            Self::Broker => lang.text(Text::Broker),
            Self::Empty => lang.text(Text::Empty),
        }
    }
}

/// Keeps feedback translatable while a message is visible.
#[derive(Clone, Copy)]
pub(crate) enum Message {
    Text(Text),
    Error(Failure),
    Retry(Failure),
    ClearFailed(Failure),
}

impl Message {
    /// Formats the latest cloud or login message for the selected language.
    pub(crate) fn localized(self, lang: Language) -> String {
        match self {
            Self::Text(key) => lang.text(key).into(),
            Self::Error(error) => error.description(lang).into(),
            Self::Retry(error) => format!("{} {}", error.description(lang), lang.text(Text::Retry)),
            Self::ClearFailed(error) => format!(
                "{} {}",
                lang.text(Text::ClearFailed),
                error.description(lang)
            ),
        }
    }
}

#[derive(Deserialize)]
struct Devices {
    devices: Vec<Printer>,
}

fn check(response: Response) -> Result<Response, Failure> {
    match response.status() {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::BAD_REQUEST => {
            Err(Failure::Auth)
        }
        status if status.is_success() => Ok(response),
        _ => Err(Failure::Network),
    }
}

async fn post(http: &Client, path: &str, body: Value) -> Result<Response, Failure> {
    check(
        http.post(format!("{API}/{path}"))
            .json(&body)
            .send()
            .await
            .map_err(|_| Failure::Network)?,
    )
}

async fn get<T: serde::de::DeserializeOwned>(
    http: &Client,
    path: &str,
    token: &SecretString,
) -> Result<T, Failure> {
    let response = http
        .get(format!("{API}/{path}"))
        .bearer_auth(token.expose_secret())
        .send()
        .await
        .map_err(|_| Failure::Network)?;
    check(response)?.json().await.map_err(|_| Failure::Format)
}

fn username(profile: &Value) -> Result<String, Failure> {
    let uid = &profile["uid"];
    let number = uid
        .as_u64()
        .or_else(|| uid.as_str()?.parse().ok())
        .ok_or(Failure::Format)?;
    Ok(format!("u_{number}"))
}

/// Looks up, stores or clears a Secret Service entry. Credentials travel through stdin.
/// Returns the lookup value or a wallet error if the operation fails.
pub(crate) async fn wallet(
    key: &str,
    operation: &str,
    token: Option<&SecretString>,
) -> Result<Option<SecretString>, Failure> {
    let mut command = Command::new("secret-tool");
    command.arg(operation);
    if token.is_some() {
        command.arg("--label=BambuStatus");
    }
    let mut child = command
        .args(["application", key])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| Failure::Wallet)?;
    if let Some(value) = token {
        child
            .stdin
            .take()
            .ok_or(Failure::Wallet)?
            .write_all(value.expose_secret().as_bytes())
            .await
            .map_err(|_| Failure::Wallet)?;
    }
    let output = child
        .wait_with_output()
        .await
        .map_err(|_| Failure::Wallet)?;
    if !output.status.success() {
        return if operation == "lookup" && output.stderr.is_empty() {
            Ok(None)
        } else {
            Err(Failure::Wallet)
        };
    }
    Ok(String::from_utf8(output.stdout)
        .ok()
        .filter(|v| !v.is_empty())
        .map(SecretString::from))
}

async fn stream(
    token: &SecretString,
    user: String,
    devices: &[Printer],
    tx: &UnboundedSender<Update>,
) -> Result<(), Failure> {
    let id = format!(
        "bs-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_nanos()
    );
    let mut options = MqttOptions::new(id, "us.mqtt.bambulab.com", 8883);
    options
        .set_transport(Transport::tls_with_config(TlsConfiguration::Native))
        .set_credentials(user, token.expose_secret())
        .set_keep_alive(Duration::from_secs(30));
    let (client, mut events) = AsyncClient::new(options, devices.len() * 2 + 1);
    let mut reports: Vec<_> = devices.iter().map(Status::initial).collect();
    let topics: Vec<_> = devices
        .iter()
        .map(|d| format!("device/{}/report", d.dev_id))
        .collect();
    for topic in &topics {
        client
            .subscribe(topic, QoS::AtMostOnce)
            .await
            .map_err(|_| Failure::Broker)?;
    }
    let mut subscribed = 0;
    loop {
        let event = events.poll().await.map_err(|error| match error {
            rumqttc::ConnectionError::ConnectionRefused(
                rumqttc::ConnectReturnCode::BadUserNamePassword
                | rumqttc::ConnectReturnCode::NotAuthorized,
            ) => Failure::Auth,
            _ => Failure::Broker,
        })?;
        match event {
            Event::Incoming(Incoming::SubAck(ack)) => {
                if ack
                    .return_codes
                    .contains(&rumqttc::SubscribeReasonCode::Failure)
                {
                    return Err(Failure::Auth);
                }
                let device = devices.get(subscribed).ok_or(Failure::Format)?;
                subscribed += 1;
                let request = format!("device/{}/request", device.dev_id);
                let payload = r#"{"pushing":{"sequence_id":"0","command":"pushall","version":1,"push_target":1}}"#;
                client
                    .publish(request, QoS::AtMostOnce, false, payload)
                    .await
                    .map_err(|_| Failure::Broker)?;
                if subscribed == devices.len() {
                    let _ = tx.send(Update::Message(Message::Text(Text::Connected)));
                }
            }
            Event::Incoming(Incoming::Publish(packet)) => {
                let Some(index) = topics.iter().position(|topic| *topic == packet.topic) else {
                    continue;
                };
                let Ok(data) = serde_json::from_slice::<Value>(&packet.payload) else {
                    continue;
                };
                if reports[index].apply(&data["print"]) {
                    let _ = tx.send(Update::Report(index, reports[index].clone()));
                }
            }
            _ => {}
        }
    }
}

async fn connect(
    http: &Client,
    token: &SecretString,
    tx: &UnboundedSender<Update>,
) -> Result<(), Failure> {
    let profile: Value = get(http, "design-user-service/my/preference", token).await?;
    let user = username(&profile)?;
    let printers: Devices = get(http, "iot-service/api/user/bind", token).await?;
    let devices = printers.devices;
    if devices.is_empty() {
        return Err(Failure::Empty);
    }
    let _ = tx.send(Update::Devices(devices.clone()));
    stream(token, user, &devices, tx).await
}

async fn login(http: &Client, email: String, code: SecretString) -> Result<SecretString, Failure> {
    let response = post(
        http,
        "user-service/user/login",
        json!({"account":email,"code":code.expose_secret()}),
    )
    .await?;
    let mut data: Value = response.json().await.map_err(|_| Failure::Format)?;
    match data["accessToken"].take() {
        Value::String(token) if !token.is_empty() => Ok(token.into()),
        _ => Err(Failure::Auth),
    }
}

/// Checks the supplied printer IP on port 8883 and sends the result to the UI.
pub(crate) async fn check_lan(ip: IpAddr, tx: UnboundedSender<Update>) {
    let reachable = matches!(
        timeout(
            Duration::from_secs(3),
            tokio::net::TcpStream::connect((ip, LAN_PORT))
        )
        .await,
        Ok(Ok(_))
    );
    let _ = tx.send(Update::Lan(reachable));
}

/// Runs the cloud session until the UI closes its command channel.
pub(crate) async fn run(
    ip: IpAddr,
    http: Client,
    mut rx: UnboundedReceiver<Action>,
    tx: UnboundedSender<Update>,
) {
    let (lan, actions) = tokio::sync::mpsc::unbounded_channel();
    let local = crate::lan::run(ip, actions, tx.clone());
    tokio::select! {
        () = local => {},
        () = account(http, &mut rx, tx, lan) => {},
    }
}

async fn account(
    http: Client,
    rx: &mut UnboundedReceiver<Action>,
    tx: UnboundedSender<Update>,
    lan: UnboundedSender<Option<crate::lan::Access>>,
) {
    let message = |text: Message| {
        let _ = tx.send(Update::Message(text));
    };
    let mut session = match wallet(KEY, "lookup", None).await {
        Ok(value) => value,
        Err(error) => {
            message(Message::Error(error));
            None
        }
    };
    loop {
        let cloud = async {
            let Some(token) = &session else {
                return std::future::pending().await;
            };
            message(Message::Text(Text::Searching));
            connect(&http, token, &tx).await
        };
        let action = {
            tokio::pin!(cloud);
            loop {
                tokio::select! {
                    command = rx.recv() => match command {
                        Some(Action::Pair(ip, device, code)) => {
                            let _ = lan.send(Some(crate::lan::Access::new(ip,device,code)));
                        }
                        Some(Action::Disable) => { let _=lan.send(None); }
                        other => break Ok(other),
                    },
                    result = &mut cloud => break Err(result),
                }
            }
        };
        let action = match action {
            Ok(command) => command,
            Err(Err(Failure::Auth)) => {
                session = None;
                let _ = tx.send(Update::CloudExpired);
                message(Message::Error(Failure::Auth));
                continue;
            }
            Err(result) => {
                if let Err(error) = result {
                    message(Message::Retry(error));
                }
                tokio::select! {
                    command=rx.recv()=>command,
                    ()=sleep(Duration::from_secs(15))=>continue,
                }
            }
        };
        match action {
            Some(Action::Code(email)) => {
                match post(
                    &http,
                    "user-service/user/sendemail/code",
                    json!({"email":email,"type":"codeLogin"}),
                )
                .await
                {
                    Ok(_) => message(Message::Text(Text::CodeSent)),
                    Err(error) => message(Message::Error(error)),
                }
            }
            Some(Action::Login(email, code)) => match login(&http, email, code).await {
                Ok(token) => {
                    if wallet(KEY, "store", Some(&token)).await.is_err() {
                        let _ = tx.send(Update::TemporarySession);
                    }
                    session = Some(token);
                }
                Err(error) => message(Message::Error(error)),
            },
            Some(Action::Pair(ip, device, code)) => {
                let _ = lan.send(Some(crate::lan::Access::new(ip, device, code)));
            }
            Some(Action::Disable) => {
                let _ = lan.send(None);
            }
            Some(Action::Logout) => {
                let _ = lan.send(None);
                session = None;
                let _ = tx.send(Update::SignedOut);
                match wallet(KEY, "clear", None).await {
                    Ok(_) => message(Message::Text(Text::SignedOut)),
                    Err(error) => message(Message::ClearFailed(error)),
                }
            }
            None => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_feedback_can_change_language_after_delivery() {
        let message = Message::Retry(Failure::Broker);
        assert_eq!(
            message.localized(Language::English),
            "Live connection lost. Retrying in 15 seconds."
        );
        assert_eq!(
            message.localized(Language::German),
            "Live-Verbindung unterbrochen. Neuer Versuch in 15 s."
        );
    }

    #[test]
    fn cloud_identity_and_device_metadata() {
        assert_eq!(username(&json!({"uid":42})).expect("uid"), "u_42");
        assert_eq!(username(&json!({"uid":"42"})).expect("uid"), "u_42");
        assert!(username(&json!({})).is_err());
        let list: Devices =
            serde_json::from_value(json!({"devices":[{"dev_id":"A","name":"P1S","online":true}]}))
                .expect("devices");
        assert!(list.devices[0].online);
        assert_eq!(list.devices[0].name, "P1S");
    }
}

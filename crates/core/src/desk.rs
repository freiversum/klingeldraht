//! This computer as a phone of the router: creating it there, with the
//! confirmation the router asks for, and removing it again.

use klingeldraht_sip::digest::Challenge;
use serde::{Deserialize, Serialize};

use crate::{Access, Error, Router, access, download, xml};

const KEYRING: &str = "de.linuxundich.Klingeldraht.Phone";
const VOIP: &str = "X_VoIP1";
const AUTH: &str = "X_AVM-DE_Auth1";
/// The router has room for this many IP phones.
const PLACES: u32 = 10;
const SIP_PORT: u16 = 5060;
/// In the call monitor, IP phones come from here.
const EXTENSION: u32 = 20;

/// The login of this computer as a phone. `Debug` leaves out the password.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Desk {
    pub index: u32,
    pub host: String,
    pub port: u16,
    pub username: String,
    password: String,
    /// The number within the home, for example `620`.
    pub internal: String,
}

impl std::fmt::Debug for Desk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Desk")
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

impl Desk {
    pub async fn load() -> Result<Option<Self>, Error> {
        access::load(KEYRING).await
    }

    pub async fn store(&self) -> Result<(), Error> {
        access::store(KEYRING, "Klingeldraht: phone", self).await
    }

    /// Removes it from the keyring only.
    pub async fn forget() -> Result<(), Error> {
        access::forget(KEYRING).await
    }

    pub fn account(&self) -> klingeldraht_sip::Account {
        klingeldraht_sip::Account {
            host: self.host.clone(),
            port: self.port,
            username: self.username.clone(),
            password: self.password.clone(),
        }
    }

    /// How the call monitor names this phone.
    pub fn extension(&self) -> u32 {
        EXTENSION + self.index
    }
}

/// How the phone is to be on the router.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub name: String,
    /// The own number for calls from here. Empty is the first one.
    pub outgoing: String,
    /// The own numbers it rings for.
    pub incoming: Vec<String>,
}

/// An IP phone the router knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Client {
    pub index: u32,
    pub username: String,
    pub name: String,
    id: String,
}

/// The router waits for somebody who presses one of its buttons or dials a
/// code.
#[derive(Clone, PartialEq, Eq)]
pub struct Confirmation {
    token: String,
    pub button: bool,
    /// To dial at a phone of the router.
    pub code: Option<String>,
}

impl std::fmt::Debug for Confirmation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Confirmation").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirmed {
    Waiting,
    Yes,
    /// It took too long, or somebody stopped it.
    No,
}

/// `button,dtmf;*14711`
fn methods(text: &str) -> (bool, Option<String>) {
    let mut button = false;
    let mut code = None;
    for method in text.split(',').map(str::trim) {
        match method.split_once(';') {
            Some(("dtmf", digits)) => code = Some(digits.trim().to_owned()),
            _ if method == "button" => button = true,
            _ => {}
        }
    }
    (button, code.filter(|c| !c.is_empty()))
}

fn clients(list: &str) -> Result<Vec<Client>, Error> {
    if list.trim().is_empty() {
        return Ok(Vec::new());
    }
    let document = roxmltree::Document::parse(list.trim())?;
    Ok(document
        .descendants()
        .filter_map(|n| {
            Some(Client {
                index: xml::text(n, "X_AVM-DE_ClientIndex")?.parse().ok()?,
                username: xml::text(n, "X_AVM-DE_ClientUsername").unwrap_or_default(),
                name: xml::text(n, "X_AVM-DE_PhoneName").unwrap_or_default(),
                id: xml::text(n, "X_AVM-DE_ClientId").unwrap_or_default(),
            })
        })
        .collect())
}

fn numbers(numbers: &[String]) -> String {
    let items: String = numbers
        .iter()
        .map(|n| format!("<Item><Number>{}</Number></Item>", xml::escape(n)))
        .collect();
    format!("<List>{items}</List>")
}

/// The router takes less than for a login: no exclamation mark.
fn password() -> String {
    let all = [access::LOWER, access::UPPER, access::DIGITS].concat();
    [
        access::random(access::LOWER, 1),
        access::random(access::UPPER, 1),
        access::random(access::DIGITS, 1),
        access::random(b"-_.", 1),
        access::random(&all, 28),
    ]
    .concat()
}

/// Marks the phone of this computer.
fn id() -> String {
    let host = std::fs::read_to_string("/etc/hostname").unwrap_or_default();
    let host: String = host.chars().filter(char::is_ascii_alphanumeric).collect();
    format!("klingeldraht-phone-{host}")
}

impl Router {
    /// Whether it can have IP phones that an app creates.
    pub fn takes_phones(&self) -> bool {
        self.offers(VOIP)
    }

    pub async fn clients(&self) -> Result<Vec<Client>, Error> {
        let out = self.call(VOIP, "X_AVM-DE_GetClients", &[]).await?;
        clients(out.get("NewX_AVM-DE_ClientList").unwrap_or_default())
    }

    /// Creates the phone of this computer, or replaces the one it had.
    /// Usually the router first wants a [`Confirmation`] and says so with
    /// [`Error::SecondFactorRequired`].
    pub async fn create_phone(
        &self,
        access: &Access,
        plan: &Plan,
        confirmation: Option<&Confirmation>,
    ) -> Result<Desk, Error> {
        let there = self.clients().await?;
        let id = id();
        let index = there
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.index)
            .or_else(|| (0..PLACES).find(|i| there.iter().all(|c| c.index != *i)))
            .ok_or_else(|| Error::Unsupported("more than ten IP phones".into()))?;
        let username = format!("klingeldraht{}", access::random(access::LOWER, 8));
        let password = password();
        let index_text = index.to_string();
        let incoming = numbers(&plan.incoming);
        let arguments = [
            ("NewX_AVM-DE_ClientIndex", index_text.as_str()),
            ("NewX_AVM-DE_ClientPassword", &password),
            ("NewX_AVM-DE_ClientUsername", &username),
            ("NewX_AVM-DE_PhoneName", &plan.name),
            // With it, the phone goes when the login of this app goes.
            ("NewX_AVM-DE_ClientId", &id),
            ("NewX_AVM-DE_OutGoingNumber", &plan.outgoing),
            ("NewX_AVM-DE_InComingNumbers", &incoming),
        ];
        let action = "X_AVM-DE_SetClient4";
        let internal = match confirmation {
            Some(c) => {
                let out = self
                    .call_confirmed(access, VOIP, action, &arguments, c)
                    .await?;
                value(&out, "NewX_AVM-DE_InternalNumber")
            }
            None => {
                let out = self.call(VOIP, action, &arguments).await?;
                out.get("NewX_AVM-DE_InternalNumber").map(Into::into)
            }
        };
        // Newer versions can have another port.
        let port = self
            .call(
                VOIP,
                "X_AVM-DE_GetClient3",
                &[("NewX_AVM-DE_ClientIndex", &index_text)],
            )
            .await
            .ok()
            .and_then(|out| out.get("NewX_AVM-DE_ClientRegistrarPort")?.parse().ok())
            .filter(|p| *p != 0)
            .unwrap_or(SIP_PORT);
        Ok(Desk {
            index,
            host: access.host.clone(),
            port,
            username,
            password,
            internal: internal.unwrap_or_else(|| (620 + index).to_string()),
        })
    }

    /// Removes the phone from the router, if it still is the one of this
    /// computer.
    pub async fn delete_phone(&self, desk: &Desk) -> Result<(), Error> {
        let ours = self
            .clients()
            .await?
            .into_iter()
            .any(|c| c.index == desk.index && (c.id == id() || c.username == desk.username));
        if !ours {
            return Ok(());
        }
        self.call(
            VOIP,
            "X_AVM-DE_DeleteClient",
            &[("NewX_AVM-DE_ClientIndex", &desk.index.to_string())],
        )
        .await
        .map(drop)
    }

    /// The router blinks from now on. It gives up after a while.
    pub async fn begin_confirmation(&self) -> Result<Confirmation, Error> {
        let out = self
            .call(AUTH, "SetConfig", &[("NewAction", "start")])
            .await?;
        match out.get("NewState").unwrap_or_default() {
            "waitingforauth" => {}
            "blocked" => return Err(Error::SecondFactorBlocked),
            "anotherauthprocess" => return Err(Error::SecondFactorBusy),
            state => return Err(Error::Answer(format!("confirmation: {state}"))),
        }
        let token = out.get("NewToken").unwrap_or_default().trim().to_owned();
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
        if token.is_empty() || !token.chars().all(plain) {
            return Err(Error::Answer("no valid token".into()));
        }
        let (button, code) = methods(out.get("NewMethods").unwrap_or_default());
        Ok(Confirmation {
            token,
            button,
            code,
        })
    }

    pub async fn confirmation(
        &self,
        access: &Access,
        confirmation: &Confirmation,
    ) -> Result<Confirmed, Error> {
        let out = self
            .call_confirmed(access, AUTH, "GetState", &[], confirmation)
            .await?;
        match value(&out, "NewState").unwrap_or_default().as_str() {
            "authenticated" => Ok(Confirmed::Yes),
            "waitingforauth" => Ok(Confirmed::Waiting),
            "blocked" => Err(Error::SecondFactorBlocked),
            "anotherauthprocess" => Err(Error::SecondFactorBusy),
            _ => Ok(Confirmed::No),
        }
    }

    pub async fn stop_confirmation(
        &self,
        access: &Access,
        confirmation: &Confirmation,
    ) -> Result<(), Error> {
        let stop = [("NewAction", "stop")];
        self.call_confirmed(access, AUTH, "SetConfig", &stop, confirmation)
            .await
            .map(drop)
    }

    /// `tr064` cannot put the token into the head of a request, so this one
    /// is made here.
    async fn call_confirmed(
        &self,
        access: &Access,
        service: &str,
        action: &str,
        arguments: &[(&str, &str)],
        confirmation: &Confirmation,
    ) -> Result<Vec<(String, String)>, Error> {
        let fingerprint = self.fingerprint.ok_or(Error::LoginRequired)?;
        let service = self.description.service(service)?;
        let kind = &service.service_type;
        let path = &service.control_url;
        if !path.starts_with('/') || path.starts_with("//") {
            return Err(Error::Answer("no valid address".into()));
        }
        let url = self
            .endpoint()
            .url("https", self.security_port().await?)?
            .join(path)
            .map_err(|_| Error::Answer("no valid address".into()))?;
        let arguments: String = arguments
            .iter()
            .map(|(name, value)| format!("<{name}>{}</{name}>", xml::escape(value)))
            .collect();
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
             <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
             s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
             <s:Header><avm:token xmlns:avm=\"avm.de\" s:mustUnderstand=\"1\">{}</avm:token></s:Header>\
             <s:Body><u:{action} xmlns:u=\"{kind}\">{arguments}</u:{action}></s:Body></s:Envelope>",
            confirmation.token
        );
        let client = download::client(fingerprint)?;
        let send = async |login: Option<String>| {
            let mut request = client
                .post(url.clone())
                .header("Content-Type", "text/xml; charset=\"utf-8\"")
                .header("SOAPAction", format!("\"{kind}#{action}\""))
                .body(body.clone());
            if let Some(login) = login {
                request = request.header("Authorization", login);
            }
            request.send().await.map_err(download::unreachable)
        };
        let mut response = send(None).await?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            let challenge = response
                .headers()
                .get_all("WWW-Authenticate")
                .iter()
                .filter_map(|h| h.to_str().ok())
                .find_map(Challenge::parse)
                .ok_or(Error::WrongCredentials)?;
            let login =
                challenge.answer(&access.username, access.plain_password(), "POST", path, 1);
            response = send(Some(login)).await?;
            if response.status() == reqwest::StatusCode::UNAUTHORIZED {
                return Err(Error::WrongCredentials);
            }
        }
        let status = response.status();
        let text = response.text().await.map_err(download::unreachable)?;
        if status.is_success() {
            answer(&text, action)
        } else {
            Err(fault(&text).unwrap_or_else(|| Error::Answer(format!("HTTP status {status}"))))
        }
    }
}

fn value(values: &[(String, String)], name: &str) -> Option<String> {
    values
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.clone())
}

fn answer(text: &str, action: &str) -> Result<Vec<(String, String)>, Error> {
    let document = roxmltree::Document::parse(text)?;
    let name = format!("{action}Response");
    let response = document
        .descendants()
        .find(|n| n.tag_name().name() == name)
        .ok_or_else(|| Error::Answer("no response".into()))?;
    Ok(response
        .children()
        .filter(roxmltree::Node::is_element)
        .map(|n| {
            (
                n.tag_name().name().to_owned(),
                n.text().unwrap_or_default().trim().to_owned(),
            )
        })
        .collect())
}

fn fault(text: &str) -> Option<Error> {
    let document = roxmltree::Document::parse(text).ok()?;
    let code: u16 = document
        .descendants()
        .find(|n| n.tag_name().name() == "errorCode")?
        .text()?
        .trim()
        .parse()
        .ok()?;
    Some(Error::from_code(code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_methods() {
        assert_eq!(methods("button,dtmf;*14711"), (true, Some("*14711".into())));
        assert_eq!(methods("button, googleauth"), (true, None));
        assert_eq!(methods(""), (false, None));
    }

    #[test]
    fn password_has_only_what_the_router_takes() {
        let password = password();
        assert_eq!(password.len(), 32);
        assert!(
            password
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        );
    }

    #[test]
    fn reads_the_phones() {
        let list = "<X_AVM-DE_ClientList><List><Item><X_AVM-DE_ClientIndex>3</X_AVM-DE_ClientIndex>\
            <X_AVM-DE_PhoneName>Office</X_AVM-DE_PhoneName><X_AVM-DE_InComingNumbers><Item><Number>1</Number>\
            <Index>0</Index></Item></X_AVM-DE_InComingNumbers></Item></List></X_AVM-DE_ClientList>";
        let clients = clients(list).unwrap();
        assert_eq!(clients.len(), 1);
        assert_eq!((clients[0].index, clients[0].name.as_str()), (3, "Office"));
        assert!(super::clients(" ").unwrap().is_empty());
    }
}

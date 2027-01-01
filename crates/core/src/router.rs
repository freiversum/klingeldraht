//! The connection to the router.

use std::time::Duration;

use tr064::{Arguments, Client, DeviceDescription, Fingerprint, SecretString, Url};

use crate::calls::{self, Call};
use crate::hosts::{self, Host};
use crate::internet::{self, Carrier, Internet, Line, Rates};
use crate::mesh::{self, Mesh};
use crate::messages::{self, Machine, Message};
use crate::number::Region;
use crate::phonebook::{self, Book, Contact, Directory, Number};
use crate::record;
use crate::wlan::{self, Network, Wps};
use crate::{Access, Error, access, download, wake, xml};

/// More than any router can have.
const MAX_PHONES: u32 = 40;
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub http_port: u16,
    pub monitor_port: u16,
}

impl Endpoint {
    /// With the usual ports.
    pub fn new(host: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            http_port: 49000,
            monitor_port: 1012,
        }
    }

    pub(crate) fn url(&self, scheme: &str, port: u16) -> Result<Url, Error> {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        Url::parse(&format!("{scheme}://{host}:{port}"))
            .map_err(|_| Error::Unreachable("the address is not valid".into()))
    }
}

/// A user of the router, for the login form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub name: String,
    pub last: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Woken {
    ByRouter,
    /// The router did not allow it, so the packet came from this computer.
    Locally,
}

#[derive(Debug)]
pub struct Router {
    endpoint: Endpoint,
    pub(crate) client: Client,
    pub(crate) description: DeviceDescription,
    pub(crate) fingerprint: Option<Fingerprint>,
}

/// WPS works for all bands of the home network at once.
const WPS_NETWORK: &str = "WLANConfiguration1";

fn place(contact: &Contact) -> Result<(String, String), Error> {
    contact
        .book
        .zip(contact.id)
        .map(|(book, id)| (book.to_string(), id.to_string()))
        .ok_or_else(|| Error::Unsupported("changing this entry".into()))
}

impl Router {
    /// Connects without a login, which is enough for the state of the
    /// connection.
    pub async fn connect(endpoint: &Endpoint) -> Result<Self, Error> {
        let client = Client::builder(endpoint.url("http", endpoint.http_port)?)
            .timeout(TIMEOUT)
            .build()?;
        let description = client.description().await?;
        Ok(Self {
            endpoint: endpoint.clone(),
            client,
            description,
            fingerprint: None,
        })
    }

    /// The certificate of the router, for the first login.
    pub async fn fetch_fingerprint(&self) -> Result<Fingerprint, Error> {
        let port = self.security_port().await?;
        Ok(tr064::fetch_fingerprint(&self.endpoint.url("https", port)?, TIMEOUT).await?)
    }

    pub(crate) async fn security_port(&self) -> Result<u16, Error> {
        let out = self.call("DeviceInfo1", "GetSecurityPort", &[]).await?;
        value(&out, "NewSecurityPort")?
            .parse()
            .map_err(|_| Error::Answer("no valid port".into()))
    }

    /// Logs in, always encrypted and only to the router with this
    /// certificate. A wrong password is sent once, never repeated.
    pub async fn login(
        &self,
        username: &str,
        password: SecretString,
        fingerprint: Fingerprint,
    ) -> Result<Self, Error> {
        let url = self.endpoint.url("https", self.security_port().await?)?;
        let client = Client::builder(url)
            .timeout(TIMEOUT)
            .pin(fingerprint)
            .credentials(username, password)
            .build()?;
        let router = Self {
            endpoint: self.endpoint.clone(),
            client,
            description: self.description.clone(),
            fingerprint: Some(fingerprint),
        };
        router
            .call("DeviceInfo1", "GetInfo", &[])
            .await
            .map(|_| ())
            .or_else(|e| match e {
                // Valid login without the right for this action.
                Error::NotPermitted => Ok(()),
                e => Err(e),
            })?;
        Ok(router)
    }

    /// Logs in with the stored app login.
    pub async fn open(access: &Access) -> Result<Self, Error> {
        Self::connect(&access.endpoint())
            .await?
            .login(&access.username, access.password(), access.fingerprint()?)
            .await
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub fn model(&self) -> &str {
        self.description
            .device
            .model_name
            .as_deref()
            .unwrap_or("Router")
    }

    pub fn offers(&self, service: &str) -> bool {
        self.description.service(service).is_ok()
    }

    pub(crate) async fn call(
        &self,
        service: &str,
        action: &str,
        arguments: &[(&str, &str)],
    ) -> Result<Arguments, Error> {
        Ok(self
            .client
            .call(self.description.service(service)?, action, arguments)
            .await?)
    }

    /// Lists come as a link with a session id. The link may name another
    /// host or port than ours, so only its path is used.
    async fn list(&self, link: &str) -> Result<String, Error> {
        let url = Url::parse(link).or_else(|_| {
            self.endpoint
                .url("http", self.endpoint.http_port)?
                .join(link)
                .map_err(|_| Error::Answer("no valid link".into()))
        })?;
        let path = match url.query() {
            Some(query) => format!("{}?{query}", url.path()),
            None => url.path().to_owned(),
        };
        // "//host/…" would be read as another host.
        if path.starts_with("//") {
            return Err(Error::Answer("no valid link".into()));
        }
        Ok(self.client.get(&path).await?)
    }

    /// The names for the login form. Empty if the router keeps them back.
    pub async fn users(&self) -> Result<Vec<User>, Error> {
        let out = self
            .call("LANConfigSecurity1", "X_AVM-DE_GetUserList", &[])
            .await?;
        let list = value(&out, "NewX_AVM-DE_UserList")?;
        if list.trim().is_empty() {
            return Ok(Vec::new());
        }
        let document = roxmltree::Document::parse(list.trim())?;
        Ok(document
            .descendants()
            .filter(|n| n.has_tag_name("Username"))
            .filter_map(|n| {
                Some(User {
                    name: n.text()?.to_owned(),
                    last: n.attribute("last_user") == Some("1"),
                })
            })
            .collect())
    }

    /// The part that tells about the internet connection, needs no login.
    /// Missing if the router is set to keep that back.
    pub async fn gateway(&self) -> Result<Gateway<'_>, Error> {
        // The general UPnP description lies beside the TR-064 one.
        let description = DeviceDescription::parse(&self.client.get("/igddesc.xml").await?)?;
        Ok(Gateway {
            router: self,
            description,
        })
    }

    /// The wireless networks. A router with several bands has one each.
    pub async fn networks(&self) -> Result<Vec<Network>, Error> {
        let mut networks = Vec::new();
        for index in 1..=5 {
            let service = format!("WLANConfiguration{index}");
            if !self.offers(&service) {
                break;
            }
            let info = self.call(&service, "GetInfo", &[]).await?;
            let extra = self
                .call(&service, "X_AVM-DE_GetWLANExtInfo", &[])
                .await
                .ok();
            networks.push(wlan::network(index, &info, extra.as_ref()));
        }
        Ok(networks)
    }

    pub async fn switch_network(&self, network: &Network, on: bool) -> Result<(), Error> {
        self.call(
            &format!("WLANConfiguration{}", network.index),
            "SetEnable",
            &[("NewEnable", if on { "1" } else { "0" })],
        )
        .await
        .map(drop)
    }

    /// Whether a device can join by the press of a button.
    pub async fn wps(&self) -> Result<Wps, Error> {
        let out = self.call(WPS_NETWORK, "X_AVM-DE_GetWPSInfo", &[]).await?;
        Ok(wlan::wps(value(&out, "NewX_AVM-DE_WPSStatus")?))
    }

    pub async fn enable_wps(&self) -> Result<(), Error> {
        self.call(
            WPS_NETWORK,
            "X_AVM-DE_SetWPSEnable",
            &[("NewX_AVM-DE_WPSEnable", "1")],
        )
        .await
        .map(drop)
    }

    /// Lets one device in and tells how it ended. [`start_wps`] with `false`
    /// ends it from outside.
    ///
    /// [`start_wps`]: Self::start_wps
    pub async fn join_by_button(&self) -> Result<Wps, Error> {
        self.start_wps(true).await?;
        // The router itself stops after two minutes.
        for step in 0..130 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            match self.wps().await? {
                Wps::Running => {}
                // It may take a moment to begin.
                Wps::Ready if step < 3 => {}
                end => return Ok(end),
            }
        }
        self.start_wps(false).await?;
        Ok(Wps::TimedOut)
    }

    /// Like the button on the router: for two minutes, a device can join.
    pub async fn start_wps(&self, start: bool) -> Result<(), Error> {
        self.call(
            WPS_NETWORK,
            "X_AVM-DE_SetWPSConfig",
            &[("NewX_AVM-DE_WPSMode", if start { "pbc" } else { "stop" })],
        )
        .await
        .map(drop)
    }

    /// `None` for an open network.
    pub async fn network_password(&self, network: &Network) -> Result<Option<String>, Error> {
        if !network.secured {
            return Ok(None);
        }
        let out = self
            .call(
                &format!("WLANConfiguration{}", network.index),
                "GetSecurityKeys",
                &[],
            )
            .await?;
        // Not trimmed, a password may end with a space.
        match value(&out, "NewKeyPassphrase")? {
            "" => Err(Error::NotPermitted),
            password => Ok(Some(password.to_owned())),
        }
    }

    /// `None` if the router says nothing about its line.
    pub async fn line(&self, carrier: Carrier) -> Result<Option<Line>, Error> {
        match carrier {
            Carrier::Fiber if self.offers("X_AVM-DE_WANFiber1") => {
                let out = self.call("X_AVM-DE_WANFiber1", "GetInfo", &[]).await?;
                let level = |name| out.get(name)?.trim().parse::<i32>().ok();
                Ok(level("NewOpticalSignalLevel")
                    .zip(level("NewTransmitOpticalLevel"))
                    .filter(|levels| *levels != (0, 0))
                    .map(|(received, sent)| Line::Fiber { received, sent }))
            }
            Carrier::Dsl if self.offers("WANDSLInterfaceConfig1") => {
                let out = self
                    .call("WANDSLInterfaceConfig1", "X_AVM-DE_GetDSLInfo", &[])
                    .await?;
                let number = |name| internet::number(&out, name) as u32;
                Ok(Some(Line::Dsl {
                    margin: (
                        number("NewDownstreamNoiseMargin"),
                        number("NewUpstreamNoiseMargin"),
                    ),
                    attenuation: (
                        number("NewDownstreamAttenuation"),
                        number("NewUpstreamAttenuation"),
                    ),
                    crc_errors: number("NewCRCErrors"),
                }))
            }
            _ => Ok(None),
        }
    }

    /// Creates the login of this app on the router and checks that it works.
    ///
    /// This changes the router: the app appears in its list of apps, and the
    /// user can remove it there. `id` marks this computer, so setting up
    /// again replaces the entry instead of adding one.
    pub async fn register(&self, id: &str, display_name: &str) -> Result<Access, Error> {
        let fingerprint = self.fingerprint.ok_or(Error::LoginRequired)?;
        let username = format!("klingeldraht{}", access::random(access::LOWER, 8));
        let password = access::password();
        self.call(
            "X_AVM-DE_AppSetup1",
            "RegisterApp",
            &[
                ("NewAppId", id),
                ("NewAppDisplayName", display_name),
                ("NewAppDeviceMAC", ""),
                ("NewAppUsername", &username),
                ("NewAppPassword", &password),
                ("NewAppRight", "RW"),
                ("NewNasRight", "NO"),
                ("NewPhoneRight", "RW"),
                ("NewHomeautoRight", "NO"),
                ("NewAppInternetRights", "0"),
            ],
        )
        .await?;
        let access = Access::new(&self.endpoint, username, password, fingerprint);
        Self::open(&access).await?;
        Ok(access)
    }

    /// Sets up Klingeldraht: logs in once with a user of the router, creates
    /// the app login, and puts only that into the keyring.
    pub async fn set_up(&self, username: &str, password: SecretString) -> Result<Access, Error> {
        let fingerprint = self.fetch_fingerprint().await?;
        let router = self.login(username, password, fingerprint).await?;
        let host = std::fs::read_to_string("/etc/hostname").unwrap_or_default();
        let host = host.trim();
        let id: String = host.chars().filter(char::is_ascii_alphanumeric).collect();
        let access = router
            .register(
                &format!("klingeldraht{id}"),
                format!("Klingeldraht {host}").trim_end(),
            )
            .await?;
        access.store().await?;
        Ok(access)
    }

    /// Name and rights of the current login, as the router reports them.
    pub async fn current_user(&self) -> Result<(String, String), Error> {
        let out = self
            .call("LANConfigSecurity1", "X_AVM-DE_GetCurrentUser", &[])
            .await?;
        Ok((
            value(&out, "NewX_AVM-DE_CurrentUsername")?.to_owned(),
            out.get("NewX_AVM-DE_CurrentUserRights")
                .unwrap_or_default()
                .to_owned(),
        ))
    }

    pub async fn calls(&self) -> Result<Vec<Call>, Error> {
        let out = self.call("X_AVM-DE_OnTel1", "GetCallList", &[]).await?;
        calls::parse(&self.list(value(&out, "NewCallListURL")?).await?)
    }

    async fn books(&self) -> Result<Vec<String>, Error> {
        let out = self
            .call("X_AVM-DE_OnTel1", "GetPhonebookList", &[])
            .await?;
        Ok(value(&out, "NewPhonebookList")?
            .split(',')
            .map(|i| i.trim().to_owned())
            .filter(|i| !i.is_empty())
            .collect())
    }

    /// All phone books, and their contacts.
    pub async fn phone_books(&self) -> Result<(Vec<Book>, Vec<Contact>), Error> {
        let mut books = Vec::new();
        let mut contacts = Vec::new();
        for id in &self.books().await? {
            let out = self
                .call("X_AVM-DE_OnTel1", "GetPhonebook", &[("NewPhonebookID", id)])
                .await?;
            let mut list = phonebook::parse(&self.list(value(&out, "NewPhonebookURL")?).await?)?;
            for contact in &mut list {
                contact.book = id.parse().ok();
            }
            contacts.append(&mut list);
            if let Ok(id) = id.parse() {
                let name = out.get("NewPhonebookName").unwrap_or_default().to_owned();
                books.push(Book { id, name });
            }
        }
        Ok((books, contacts))
    }

    /// The contacts of all phone books.
    pub async fn contacts(&self) -> Result<Vec<Contact>, Error> {
        Ok(self.phone_books().await?.1)
    }

    pub async fn add_book(&self, name: &str) -> Result<(), Error> {
        self.call(
            "X_AVM-DE_OnTel1",
            "AddPhonebook",
            &[("NewPhonebookExtraID", ""), ("NewPhonebookName", name)],
        )
        .await
        .map(drop)
    }

    /// With all its contacts. The first one cannot go.
    pub async fn delete_book(&self, book: &Book) -> Result<(), Error> {
        let id = book.id.to_string();
        // The numbers are given anew when somebody else deletes one.
        let out = self
            .call(
                "X_AVM-DE_OnTel1",
                "GetPhonebook",
                &[("NewPhonebookID", &id)],
            )
            .await?;
        if out.get("NewPhonebookName").unwrap_or_default() != book.name {
            return Err(Error::Changed);
        }
        let extra = out
            .get("NewPhonebookExtraID")
            .unwrap_or_default()
            .to_owned();
        self.call(
            "X_AVM-DE_OnTel1",
            "DeletePhonebook",
            &[("NewPhonebookID", &id), ("NewPhonebookExtraID", &extra)],
        )
        .await
        .map(drop)
    }

    pub async fn add_contact(
        &self,
        book: u32,
        name: &str,
        numbers: &[Number],
    ) -> Result<(), Error> {
        self.store_contact(&book.to_string(), &phonebook::entry(name, numbers))
            .await
    }

    /// The first of `numbers` are the ones the contact has, in the same
    /// order. Empty ones go, new ones follow.
    pub async fn edit_contact(
        &self,
        old: &Contact,
        name: &str,
        numbers: &[Number],
    ) -> Result<(), Error> {
        let (book, id) = place(old)?;
        let out = self
            .call(
                "X_AVM-DE_OnTel1",
                "GetPhonebookEntryUID",
                &[
                    ("NewPhonebookID", &book),
                    ("NewPhonebookEntryUniqueID", &id),
                ],
            )
            .await?;
        let entry = phonebook::edit(value(&out, "NewPhonebookEntryData")?, old, name, numbers)?;
        self.store_contact(&book, &entry).await
    }

    async fn store_contact(&self, book: &str, entry: &str) -> Result<(), Error> {
        self.call(
            "X_AVM-DE_OnTel1",
            "SetPhonebookEntryUID",
            &[("NewPhonebookID", book), ("NewPhonebookEntryData", entry)],
        )
        .await
        .map(drop)
    }

    pub async fn delete_contact(&self, contact: &Contact) -> Result<(), Error> {
        let (book, id) = place(contact)?;
        self.call(
            "X_AVM-DE_OnTel1",
            "DeletePhonebookEntryUID",
            &[
                ("NewPhonebookID", &book),
                ("NewPhonebookEntryUniqueID", &id),
            ],
        )
        .await
        .map(drop)
    }

    /// Country and area code of the line.
    pub async fn region(&self) -> Result<Region, Error> {
        let country = self
            .call("X_VoIP1", "X_AVM-DE_GetVoIPCommonCountryCode", &[])
            .await?;
        let area = self
            .call("X_VoIP1", "X_AVM-DE_GetVoIPCommonAreaCode", &[])
            .await?;
        let code = |out: &Arguments, name| {
            out.get(name)
                .unwrap_or_default()
                .trim_start_matches('0')
                .to_owned()
        };
        let country = code(&country, "NewX_AVM-DE_LKZ");
        Ok(Region {
            country: if country.is_empty() {
                Region::default().country
            } else {
                country
            },
            area: code(&area, "NewX_AVM-DE_OKZ"),
        })
    }

    pub async fn directory(&self) -> Result<Directory, Error> {
        // Without the codes, full numbers still match.
        let region = self.region().await.unwrap_or_default();
        Ok(Directory::new(region, &self.contacts().await?))
    }

    pub async fn machines(&self) -> Result<Vec<Machine>, Error> {
        let out = self.call("X_AVM-DE_TAM1", "GetList", &[]).await?;
        messages::parse_machines(value(&out, "NewTAMList")?)
    }

    pub async fn messages(&self, machine: u32) -> Result<Vec<Message>, Error> {
        let out = self
            .call(
                "X_AVM-DE_TAM1",
                "GetMessageList",
                &[("NewIndex", &machine.to_string())],
            )
            .await?;
        messages::parse(&self.list(value(&out, "NewURL")?).await?)
    }

    /// The recording as a WAV file.
    pub async fn recording(&self, message: &Message) -> Result<Vec<u8>, Error> {
        // The session id for downloads comes with the link to the list.
        let out = self
            .call(
                "X_AVM-DE_TAM1",
                "GetMessageList",
                &[("NewIndex", &message.machine.to_string())],
            )
            .await?;
        self.download(value(&out, "NewURL")?, message.path.as_deref())
            .await
    }

    /// The fax of a call, usually as a PDF file.
    pub async fn fax(&self, call: &Call) -> Result<Vec<u8>, Error> {
        let out = self.call("X_AVM-DE_OnTel1", "GetCallList", &[]).await?;
        self.download(value(&out, "NewCallListURL")?, call.path.as_deref())
            .await
    }

    /// Fetches a file, with the session of the link to the list it was in.
    async fn download(&self, link: &str, path: Option<&str>) -> Result<Vec<u8>, Error> {
        let fingerprint = self.fingerprint.ok_or(Error::LoginRequired)?;
        let path = path.ok_or_else(|| Error::Answer("no file".into()))?;
        let link = Url::parse(link).map_err(|_| Error::Answer("no valid link".into()))?;
        let sid = link
            .query_pairs()
            .find(|(name, _)| name == "sid")
            .ok_or_else(|| Error::Answer("no session".into()))?
            .1
            .into_owned();
        // Documented both with and without the script in front.
        let file = path.strip_prefix("/download.lua?path=").unwrap_or(path);
        let mut url = self.endpoint.url("https", self.security_port().await?)?;
        url.set_path("/download.lua");
        url.query_pairs_mut()
            .append_pair("path", file)
            .append_pair("sid", &sid);
        download::fetch(url, fingerprint).await
    }

    /// The own numbers that can make calls.
    pub async fn numbers(&self) -> Result<Vec<String>, Error> {
        let out = self.call("X_VoIP1", "X_AVM-DE_GetNumbers", &[]).await?;
        let list = value(&out, "NewNumberList")?.trim();
        if list.is_empty() {
            return Ok(Vec::new());
        }
        let document = roxmltree::Document::parse(list)?;
        let mut numbers: Vec<String> = Vec::new();
        for number in document
            .descendants()
            .filter(|n| n.has_tag_name("Item"))
            .filter_map(|n| xml::text(n, "Number"))
        {
            if !numbers.contains(&number) {
                numbers.push(number);
            }
        }
        Ok(numbers)
    }

    pub async fn mark_message(&self, message: &Message, new: bool) -> Result<(), Error> {
        self.call(
            "X_AVM-DE_TAM1",
            "MarkMessage",
            &[
                ("NewIndex", &message.machine.to_string()),
                ("NewMessageIndex", &message.index.to_string()),
                ("NewMarkedAsRead", if new { "0" } else { "1" }),
            ],
        )
        .await
        .map(drop)
    }

    pub async fn delete_message(&self, message: &Message) -> Result<(), Error> {
        self.call(
            "X_AVM-DE_TAM1",
            "DeleteMessage",
            &[
                ("NewIndex", &message.machine.to_string()),
                ("NewMessageIndex", &message.index.to_string()),
            ],
        )
        .await
        .map(drop)
    }

    /// The phone that rings for [`dial`](Self::dial), or `None` if the
    /// dialling help of the router is not set up.
    pub async fn dialling_phone(&self) -> Result<Option<String>, Error> {
        let out = self.call("X_VoIP1", "X_AVM-DE_DialGetConfig", &[]).await?;
        Ok(out
            .get("NewX_AVM-DE_PhoneName")
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(Into::into))
    }

    /// The phones that can ring for [`dial`](Self::dial).
    pub async fn phones(&self) -> Result<Vec<String>, Error> {
        let mut phones = Vec::new();
        for index in 1..=MAX_PHONES {
            match self
                .call(
                    "X_VoIP1",
                    "X_AVM-DE_GetPhonePort",
                    &[("NewIndex", &index.to_string())],
                )
                .await
            {
                Ok(out) => match out.get("NewX_AVM-DE_PhoneName").map(str::trim) {
                    Some(name) if !name.is_empty() => phones.push(name.to_owned()),
                    _ => break,
                },
                // Past the last one.
                Err(Error::Router { code: 713 | 402 }) => break,
                Err(e) => return Err(e),
            }
        }
        Ok(phones)
    }

    /// Picks the phone for [`dial`](Self::dial), for every program that uses
    /// the dialling help. `phone` is one of [`phones`](Self::phones).
    pub async fn set_dialling_phone(&self, phone: &str) -> Result<(), Error> {
        self.call(
            "X_VoIP1",
            "X_AVM-DE_DialSetConfig",
            &[("NewX_AVM-DE_PhoneName", phone)],
        )
        .await
        .map(drop)
    }

    /// Stops what [`dial`](Self::dial) has begun.
    pub async fn stop_dialling(&self) -> Result<(), Error> {
        self.call("X_VoIP1", "X_AVM-DE_DialHangup", &[])
            .await
            .map(drop)
    }

    /// Lets the router call: the own phone rings, and the number is dialled
    /// when it is picked up.
    pub async fn dial(&self, number: &str) -> Result<(), Error> {
        // Phone books have them with spaces and the like.
        let number: String = number
            .chars()
            .filter(|c| c.is_ascii_digit() || "+*#".contains(*c))
            .collect();
        self.call(
            "X_VoIP1",
            "X_AVM-DE_DialNumber",
            &[("NewX_AVM-DE_PhoneNumber", &number)],
        )
        .await
        .map(drop)
    }

    /// The numbers whose calls the router rejects.
    pub async fn blocked(&self) -> Result<Vec<Contact>, Error> {
        let out = self
            .call("X_AVM-DE_OnTel1", "GetCallBarringList", &[])
            .await?;
        phonebook::parse(&self.list(value(&out, "NewPhonebookURL")?).await?)
    }

    pub async fn block(&self, number: &str, name: &str) -> Result<(), Error> {
        let entry = phonebook::entry(
            name,
            &[Number {
                kind: "home".into(),
                number: number.into(),
            }],
        );
        self.call(
            "X_AVM-DE_OnTel1",
            "SetCallBarringEntry",
            &[("NewPhonebookEntryData", &entry)],
        )
        .await
        .map(drop)
    }

    pub async fn unblock(&self, id: u32) -> Result<(), Error> {
        self.call(
            "X_AVM-DE_OnTel1",
            "DeleteCallBarringEntryUID",
            &[("NewPhonebookEntryUniqueID", &id.to_string())],
        )
        .await
        .map(drop)
    }

    /// Band and signal, for the devices at the router itself.
    pub async fn add_radio(&self, hosts: &mut [Host], networks: &[Network]) -> Result<(), Error> {
        let out = self
            .call(WPS_NETWORK, "X_AVM-DE_GetWLANDeviceListPath", &[])
            .await?;
        let list = self
            .list(value(&out, "NewX_AVM-DE_WLANDeviceListPath")?)
            .await?;
        hosts::add_radio(hosts, &list, networks)
    }

    /// Who is connected where. The router needs about two seconds for it.
    pub async fn mesh(&self) -> Result<Mesh, Error> {
        let out = self.call("Hosts1", "X_AVM-DE_GetMeshListPath", &[]).await?;
        let list = self.list(value(&out, "NewX_AVM-DE_MeshListPath")?).await?;
        mesh::parse(&list)
    }

    /// Lets a repeater install its update. It restarts for that.
    pub async fn update_device(&self, mac: &str) -> Result<(), Error> {
        self.call("Hosts1", "X_AVM-DE_HostDoUpdate", &[("NewMACAddress", mac)])
            .await
            .map(drop)
    }

    pub async fn hosts(&self) -> Result<Vec<Host>, Error> {
        let out = self.call("Hosts1", "X_AVM-DE_GetHostListPath", &[]).await?;
        hosts::parse(&self.list(value(&out, "NewX_AVM-DE_HostListPath")?).await?)
    }

    /// Wakes a device through the router, or directly if the login is not
    /// allowed to.
    pub async fn wake(&self, mac: &str) -> Result<Woken, Error> {
        let bytes =
            wake::parse_mac(mac).ok_or_else(|| Error::Answer("no valid MAC address".into()))?;
        match self
            .call(
                "Hosts1",
                "X_AVM-DE_WakeOnLANByMACAddress",
                &[("NewMACAddress", mac)],
            )
            .await
        {
            Ok(_) => Ok(Woken::ByRouter),
            Err(Error::NotPermitted | Error::Unsupported(_)) => {
                wake::send(bytes).await?;
                Ok(Woken::Locally)
            }
            Err(e) => Err(e),
        }
    }
}

/// See [`Router::gateway`].
#[derive(Debug)]
pub struct Gateway<'a> {
    router: &'a Router,
    description: DeviceDescription,
}

impl Gateway<'_> {
    async fn call(&self, service: &str, action: &str) -> Result<Arguments, Error> {
        Ok(self
            .router
            .client
            .call(self.description.service(service)?, action, &[])
            .await?)
    }

    pub async fn state(&self) -> Result<Internet, Error> {
        const CONNECTION: &str = "WANIPConnection:1";
        let status = self.call(CONNECTION, "GetStatusInfo").await?;
        let link = self
            .call("WANCommonInterfaceConfig:1", "GetCommonLinkProperties")
            .await?;
        // Not every connection has both kinds of addresses.
        let v4 = self.call(CONNECTION, "GetExternalIPAddress").await;
        let v6 = self
            .call(CONNECTION, "X_AVM_DE_GetExternalIPv6Address")
            .await;
        let prefix = self.call(CONNECTION, "X_AVM_DE_GetIPv6Prefix").await;
        Ok(Internet {
            connected: status.get("NewConnectionStatus") == Some("Connected"),
            uptime: Duration::from_secs(internet::number(&status, "NewUptime")),
            carrier: internet::carrier(link.get("NewWANAccessType").unwrap_or_default()),
            max_down: internet::number(&link, "NewLayer1DownstreamMaxBitRate"),
            max_up: internet::number(&link, "NewLayer1UpstreamMaxBitRate"),
            ipv4: v4
                .ok()
                .and_then(|o| internet::address(&o, "NewExternalIPAddress")),
            ipv6: v6
                .ok()
                .and_then(|o| internet::address(&o, "NewExternalIPv6Address")),
            prefix: prefix.ok().and_then(|o| {
                let prefix = internet::address(&o, "NewIPv6Prefix")?;
                Some(format!("{prefix}/{}", o.get("NewPrefixLength")?.trim()))
            }),
        })
    }

    /// What [`record`] writes down.
    pub async fn reading(&self) -> Result<record::Reading, Error> {
        const CONNECTION: &str = "WANIPConnection:1";
        let router = self
            .description
            .device
            .udn
            .clone()
            .ok_or_else(|| Error::Answer("UDN is missing".into()))?;
        let status = self.call(CONNECTION, "GetStatusInfo").await?;
        let counter = self
            .call("WANCommonInterfaceConfig:1", "GetAddonInfos")
            .await?;
        let total = |name| counter.get(name)?.trim().parse().ok();
        let v4 = self.call(CONNECTION, "GetExternalIPAddress").await.ok();
        let prefix = self.call(CONNECTION, "X_AVM_DE_GetIPv6Prefix").await.ok();
        let uptime = internet::number(&status, "NewUptime");
        Ok(record::Reading {
            router,
            at: record::now(),
            connected: status.get("NewConnectionStatus") == Some("Connected"),
            uptime: (uptime > 0).then(|| Duration::from_secs(uptime)),
            // The other counters start again after four gigabytes.
            total: total("NewX_AVM_DE_TotalBytesReceived64")
                .zip(total("NewX_AVM_DE_TotalBytesSent64"))
                .map(|(down, up)| record::Volume { down, up }),
            ipv4: v4.and_then(|o| internet::address(&o, "NewExternalIPAddress")),
            prefix: prefix.and_then(|o| internet::address(&o, "NewIPv6Prefix")),
        })
    }

    pub async fn rates(&self) -> Result<Rates, Error> {
        let out = self
            .call("WANCommonInterfaceConfig:1", "GetAddonInfos")
            .await?;
        Ok(Rates {
            down: internet::number(&out, "NewByteReceiveRate"),
            up: internet::number(&out, "NewByteSendRate"),
        })
    }
}

pub(crate) fn value<'a>(out: &'a Arguments, name: &str) -> Result<&'a str, Error> {
    out.get(name)
        .ok_or_else(|| Error::Answer(format!("{name} is missing")))
}

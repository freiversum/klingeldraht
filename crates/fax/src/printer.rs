//! A printer that turns print jobs into faxes: speaks IPP on this computer
//! only, so that CUPS can use it without a driver.
//!
//! Every program may reach it, so a job never sends a fax by itself; it
//! only ends up in front of the user.

use std::io;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use tokio::net::TcpListener;
use tokio::sync::mpsc;

/// Fixed, because CUPS remembers the address.
pub const PORT: u16 = 18631;
/// A fax with hundreds of scanned pages would take a day to send.
const LIMIT: usize = 128 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Print {
    /// Name of the document, from the program that prints.
    pub title: String,
    /// The document, for the receiver to delete.
    pub file: PathBuf,
}

struct Printer {
    folder: PathBuf,
    jobs: mpsc::Sender<Print>,
    last: AtomicI32,
    /// Title of a job whose document has not come yet.
    waiting: std::sync::Mutex<Option<String>>,
}

/// Listens on this computer. Fails if something else uses the port.
pub async fn listen(port: u16) -> io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await
}

/// Runs until aborted. Documents go into `folder`.
pub async fn serve(
    listener: TcpListener,
    folder: PathBuf,
    jobs: mpsc::Sender<Print>,
) -> io::Result<()> {
    std::fs::create_dir_all(&folder)?;
    let state = Arc::new(Printer {
        folder,
        jobs,
        last: AtomicI32::new(0),
        waiting: std::sync::Mutex::default(),
    });
    let app = axum::Router::new()
        .route("/ipp/print", post(print))
        .with_state(state);
    axum::serve(listener, app).await
}

/// Where CUPS finds the printer.
pub fn address(port: u16) -> String {
    format!("ipp://localhost:{port}/ipp/print")
}

const PRINT_JOB: u16 = 0x02;
const VALIDATE_JOB: u16 = 0x04;
const CREATE_JOB: u16 = 0x05;
const SEND_DOCUMENT: u16 = 0x06;
const CANCEL_JOB: u16 = 0x08;
const GET_JOB: u16 = 0x09;
const GET_JOBS: u16 = 0x0a;
const GET_PRINTER: u16 = 0x0b;

const OK: u16 = 0x0000;
const BAD_REQUEST: u16 = 0x0400;
const NOT_POSSIBLE: u16 = 0x0404;
const WRONG_FORMAT: u16 = 0x040a;
const INTERNAL: u16 = 0x0500;
const NOT_SUPPORTED: u16 = 0x0501;

/// Tags of values.
const INTEGER: u8 = 0x21;
const BOOLEAN: u8 = 0x22;
const ENUM: u8 = 0x23;
const RESOLUTION: u8 = 0x32;
const COLLECTION: u8 = 0x34;
const TEXT: u8 = 0x41;
const NAME: u8 = 0x42;
const KEYWORD: u8 = 0x44;
const URI: u8 = 0x45;
const CHARSET: u8 = 0x47;
const LANGUAGE: u8 = 0x48;
const FORMAT: u8 = 0x49;

struct Request {
    version: [u8; 2],
    operation: u16,
    id: [u8; 4],
    /// Name and text of the attributes with a single value.
    attributes: Vec<(String, String)>,
    /// Where the document starts.
    end: usize,
}

impl Request {
    fn get(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

fn parse(bytes: &[u8]) -> Option<Request> {
    let word = |at: usize| {
        Some(usize::from(u16::from_be_bytes(
            bytes.get(at..at + 2)?.try_into().ok()?,
        )))
    };
    let mut attributes = Vec::new();
    let mut at = 8;
    loop {
        let tag = *bytes.get(at)?;
        at += 1;
        match tag {
            0x03 => break,
            0..0x10 => {}
            _ => {
                let length = word(at)?;
                let name = bytes.get(at + 2..at + 2 + length)?;
                at += 2 + length;
                let length = word(at)?;
                let value = bytes.get(at + 2..at + 2 + length)?;
                at += 2 + length;
                if !name.is_empty() {
                    let text = |t| String::from_utf8_lossy(t).into_owned();
                    attributes.push((text(name), text(value)));
                }
            }
        }
    }
    Some(Request {
        version: [bytes[0], bytes[1]],
        operation: word(2)? as u16,
        id: bytes[4..8].try_into().ok()?,
        attributes,
        end: at,
    })
}

struct Answer(Vec<u8>);

impl Answer {
    fn new(request: &Request, status: u16) -> Self {
        // In the version that was asked for; the two do not differ here.
        let mut this = Self(request.version.to_vec());
        this.0.extend(status.to_be_bytes());
        this.0.extend(request.id);
        this.0.push(0x01);
        this.text(CHARSET, "attributes-charset", &["utf-8"]);
        this.text(LANGUAGE, "attributes-natural-language", &["en"]);
        this
    }

    fn group(&mut self, tag: u8) {
        self.0.push(tag);
    }

    fn value(&mut self, tag: u8, name: &str, value: &[u8]) {
        self.0.push(tag);
        for part in [name.as_bytes(), value] {
            self.0.extend((part.len() as u16).to_be_bytes());
            self.0.extend(part);
        }
    }

    /// Further values of an attribute come without its name.
    fn values<T: AsRef<[u8]>>(&mut self, tag: u8, name: &str, values: &[T]) {
        for (i, value) in values.iter().enumerate() {
            self.value(tag, if i == 0 { name } else { "" }, value.as_ref());
        }
    }

    fn text(&mut self, tag: u8, name: &str, values: &[&str]) {
        self.values(tag, name, values);
    }

    fn numbers(&mut self, tag: u8, name: &str, values: &[i32]) {
        let values: Vec<_> = values.iter().map(|v| v.to_be_bytes()).collect();
        self.values(tag, name, &values);
    }

    fn yes(&mut self, name: &str) {
        self.value(BOOLEAN, name, &[1]);
    }

    /// A value that has parts of its own.
    fn collection(&mut self, name: &str, parts: impl FnOnce(&mut Self)) {
        self.value(COLLECTION, name, b"");
        parts(self);
        self.value(0x37, "", b"");
    }

    fn part(&mut self, name: &str) {
        self.value(0x4a, "", name.as_bytes());
    }

    fn media(&mut self, name: &str) {
        self.collection(name, |a| {
            a.part("media-size");
            a.collection("", |a| {
                for (name, value) in [("x-dimension", WIDTH), ("y-dimension", HEIGHT)] {
                    a.part(name);
                    a.numbers(INTEGER, "", &[value]);
                }
            });
            for side in SIDES {
                a.part(&format!("media-{side}-margin"));
                a.numbers(INTEGER, "", &[MARGIN]);
            }
        });
    }

    fn job(&mut self, port: &str, id: i32) {
        self.group(0x02);
        self.numbers(INTEGER, "job-id", &[id]);
        self.text(URI, "job-uri", &[&format!("ipp://{port}/ipp/print/{id}")]);
        // What comes after the printing is up to the user, so for CUPS the
        // job is completed.
        self.numbers(ENUM, "job-state", &[9]);
        self.text(
            KEYWORD,
            "job-state-reasons",
            &["job-completed-successfully"],
        );
    }

    fn printer(&mut self, host: &str, last: i32) {
        self.group(0x04);
        let uri = format!("ipp://{host}/ipp/print");
        self.text(URI, "printer-uri-supported", &[&uri]);
        self.text(KEYWORD, "uri-security-supported", &["none"]);
        self.text(KEYWORD, "uri-authentication-supported", &["none"]);
        self.text(NAME, "printer-name", &["Klingeldraht_Fax"]);
        self.text(TEXT, "printer-info", &["Klingeldraht Fax"]);
        self.text(TEXT, "printer-location", &[""]);
        self.text(URI, "printer-more-info", &[&uri]);
        self.text(TEXT, "printer-make-and-model", &["Klingeldraht Fax"]);
        self.text(
            URI,
            "printer-uuid",
            &["urn:uuid:6f1d2b0e-7a53-4c0e-9d7c-3f5b6a1e8c42"],
        );
        self.numbers(ENUM, "printer-state", &[3]);
        self.text(KEYWORD, "printer-state-reasons", &["none"]);
        self.yes("printer-is-accepting-jobs");
        self.numbers(INTEGER, "queued-job-count", &[0]);
        self.numbers(INTEGER, "printer-up-time", &[last + 1]);
        self.text(KEYWORD, "ipp-versions-supported", &["1.1", "2.0"]);
        self.numbers(
            ENUM,
            "operations-supported",
            &[
                PRINT_JOB,
                VALIDATE_JOB,
                CREATE_JOB,
                SEND_DOCUMENT,
                CANCEL_JOB,
                GET_JOB,
                GET_JOBS,
                GET_PRINTER,
            ]
            .map(i32::from),
        );
        self.text(CHARSET, "charset-configured", &["utf-8"]);
        self.text(CHARSET, "charset-supported", &["utf-8"]);
        self.text(LANGUAGE, "natural-language-configured", &["en"]);
        self.text(LANGUAGE, "generated-natural-language-supported", &["en"]);
        self.text(FORMAT, "document-format-default", &["application/pdf"]);
        self.text(FORMAT, "document-format-supported", &["application/pdf"]);
        self.text(KEYWORD, "pdl-override-supported", &["attempted"]);
        self.text(KEYWORD, "compression-supported", &["none"]);
        self.text(
            KEYWORD,
            "multiple-document-handling-supported",
            &["single-document"],
        );
        self.numbers(INTEGER, "copies-default", &[1]);
        self.value(0x33, "copies-supported", &[0, 0, 0, 1, 0, 0, 0, 1]);
        self.text(KEYWORD, "media-default", &[MEDIA]);
        self.text(KEYWORD, "media-ready", &[MEDIA]);
        self.text(KEYWORD, "media-supported", &[MEDIA]);
        self.media("media-col-default");
        self.media("media-col-ready");
        self.media("media-col-database");
        self.collection("media-size-supported", |a| {
            for (name, value) in [("x-dimension", WIDTH), ("y-dimension", HEIGHT)] {
                a.part(name);
                a.numbers(INTEGER, "", &[value]);
            }
        });
        for side in SIDES {
            self.numbers(
                INTEGER,
                &format!("media-{side}-margin-supported"),
                &[MARGIN],
            );
        }
        self.text(KEYWORD, "sides-default", &["one-sided"]);
        self.text(KEYWORD, "sides-supported", &["one-sided"]);
        self.text(KEYWORD, "print-color-mode-default", &["monochrome"]);
        self.text(KEYWORD, "print-color-mode-supported", &["monochrome"]);
        self.numbers(ENUM, "print-quality-default", &[4]);
        self.numbers(ENUM, "print-quality-supported", &[4]);
        self.numbers(ENUM, "orientation-requested-supported", &[3, 4]);
        self.text(KEYWORD, "output-bin-default", &["face-up"]);
        self.text(KEYWORD, "output-bin-supported", &["face-up"]);
        for name in ["printer-resolution-default", "printer-resolution-supported"] {
            // 204 by 196 dots per inch, as a fine fax.
            self.value(RESOLUTION, name, &[0, 0, 0, 204, 0, 0, 0, 196, 3]);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.0.push(0x03);
        self.0
    }
}

const MEDIA: &str = "iso_a4_210x297mm";
/// Hundredths of a millimetre.
const WIDTH: i32 = 21000;
const HEIGHT: i32 = 29700;
/// The top line of the page belongs to the sender line of the fax.
const MARGIN: i32 = 500;
const SIDES: [&str; 4] = ["top", "bottom", "left", "right"];

async fn print(State(printer): State<Arc<Printer>>, headers: HeaderMap, body: Body) -> Response {
    let text = |name| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    };
    // A web page must not print: browsers ask first before they send this
    // type, and never get an answer. The name stops a page that gives its
    // own address as that of this computer.
    let host = text(header::HOST);
    let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
    if text(header::CONTENT_TYPE) != "application/ipp" {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
    if !matches!(name, "localhost" | "127.0.0.1") {
        return StatusCode::FORBIDDEN.into_response();
    }
    let host = host.to_owned();
    let Ok(body) = axum::body::to_bytes(body, LIMIT).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let Some(request) = parse(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (status, job) = printer.handle(&request, &body);
    let mut answer = Answer::new(&request, status);
    if status == OK {
        match request.operation {
            GET_PRINTER => answer.printer(&host, printer.last.load(Ordering::Relaxed)),
            _ => {
                if let Some(id) = job {
                    answer.job(&host, id);
                }
            }
        }
    }
    let document = request.operation == PRINT_JOB || request.operation == SEND_DOCUMENT;
    if document && status == OK {
        let title = printer.title(&request);
        let result = printer
            .keep(job.unwrap_or(0), title, &body[request.end..])
            .await;
        if let Err(e) = result {
            eprintln!("klingeldraht: print job: {e}");
            answer = Answer::new(&request, INTERNAL);
        }
    }
    (
        [(header::CONTENT_TYPE, "application/ipp")],
        Bytes::from(answer.finish()),
    )
        .into_response()
}

impl Printer {
    /// The status, and the number of the job it is about.
    fn handle(&self, request: &Request, body: &Bytes) -> (u16, Option<i32>) {
        let last = self.last.load(Ordering::Relaxed);
        let format = request.get("document-format").unwrap_or("application/pdf");
        let readable = matches!(format, "application/pdf" | "application/octet-stream");
        let asked = request
            .get("job-id")
            .and_then(|v| <[u8; 4]>::try_from(v.as_bytes()).ok())
            .map_or(last, i32::from_be_bytes);
        match request.operation {
            PRINT_JOB | SEND_DOCUMENT | VALIDATE_JOB if !readable => (WRONG_FORMAT, None),
            PRINT_JOB | SEND_DOCUMENT if !body[request.end..].starts_with(b"%PDF") => {
                (WRONG_FORMAT, None)
            }
            PRINT_JOB => (OK, Some(self.last.fetch_add(1, Ordering::Relaxed) + 1)),
            CREATE_JOB => {
                self.waiting
                    .lock()
                    .expect("no panic")
                    .replace(self.title(request));
                (OK, Some(self.last.fetch_add(1, Ordering::Relaxed) + 1))
            }
            SEND_DOCUMENT | GET_JOB => (OK, Some(asked)),
            CANCEL_JOB => (NOT_POSSIBLE, None),
            VALIDATE_JOB | GET_JOBS | GET_PRINTER => (OK, None),
            0 => (BAD_REQUEST, None),
            _ => (NOT_SUPPORTED, None),
        }
    }

    fn title(&self, request: &Request) -> String {
        request
            .get("job-name")
            .map(Into::into)
            .or_else(|| self.waiting.lock().expect("no panic").take())
            .or_else(|| request.get("document-name").map(Into::into))
            .unwrap_or_default()
    }

    async fn keep(&self, id: i32, title: String, document: &[u8]) -> io::Result<()> {
        let file = self
            .folder
            .join(format!("print-{}-{id}.pdf", std::process::id()));
        write(&file, document).await?;
        let _ = self.jobs.send(Print { title, file }).await;
        Ok(())
    }
}

/// Only the user may read it.
async fn write(file: &Path, content: &[u8]) -> io::Result<()> {
    use tokio::io::AsyncWriteExt;
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(file)
        .await?;
    file.write_all(content).await?;
    file.flush().await
}

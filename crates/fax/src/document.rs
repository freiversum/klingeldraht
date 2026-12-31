//! Turns documents into fax pages and into pictures, with Ghostscript.

use std::io;
use std::path::{Path, PathBuf};

use tokio::process::Command;

/// Ghostscript is missing, or could not read the document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unreadable {
    NoGhostscript,
    Document(String),
}

impl From<io::Error> for Unreadable {
    fn from(e: io::Error) -> Self {
        Self::Document(e.to_string())
    }
}

/// `input` must not be a name that Ghostscript could take for an option.
async fn run(options: &[&str], output: &Path, input: &Path) -> Result<(), Unreadable> {
    let input = std::path::absolute(input)?;
    let mut target = std::ffi::OsString::from("-sOutputFile=");
    target.push(output);
    let mut command = Command::new("gs");
    // -dSAFER: a document may not read or write other files.
    command
        .args(["-q", "-dNOPAUSE", "-dBATCH", "-dSAFER"])
        .args(options)
        .arg(target)
        .arg("-f")
        .arg(input)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let result = command.output().await.map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            Unreadable::NoGhostscript
        } else {
            e.into()
        }
    })?;
    if result.status.success() {
        Ok(())
    } else {
        let text = [result.stdout, result.stderr].concat();
        Err(Unreadable::Document(
            String::from_utf8_lossy(&text)
                .lines()
                .next()
                .unwrap_or("no details")
                .to_owned(),
        ))
    }
}

/// Writes the fax pages, black and white, as a TIFF file. Returns how many.
pub async fn fax(document: &Path, fine: bool, output: &Path) -> Result<u32, Unreadable> {
    run(
        &[
            "-sDEVICE=tiffg4",
            "-sPAPERSIZE=a4",
            "-dFIXEDMEDIA",
            "-dPDFFitPage",
            "-dMaxStripSize=0",
            if fine { "-r204x196" } else { "-r204x98" },
        ],
        output,
        document,
    )
    .await?;
    match pages(&tokio::fs::read(output).await?) {
        Some(count) if count > 0 => Ok(count),
        _ => Err(Unreadable::Document("no pages".into())),
    }
}

/// Counts the images in a TIFF file.
pub fn pages(file: &[u8]) -> Option<u32> {
    let little = match file.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let bytes = |at: usize, count: usize| {
        let mut value = 0usize;
        for i in 0..count {
            let byte = *file.get(at + if little { count - 1 - i } else { i })?;
            value = value << 8 | usize::from(byte);
        }
        Some(value)
    };
    let (mut at, mut count) = (bytes(4, 4)?, 0);
    while at != 0 {
        count += 1;
        // A file that leads back to itself would never end.
        if count > 10_000 {
            return None;
        }
        at = bytes(at + 2 + 12 * bytes(at, 2)?, 4)?;
    }
    Some(count)
}

/// Draws the pages of a document as pictures into this folder.
pub async fn pictures(document: &Path, folder: &Path) -> Result<Vec<PathBuf>, Unreadable> {
    run(
        &[
            "-sDEVICE=pnggray",
            // Drawn large and scaled down: a fax has only black and white.
            "-r300",
            "-dDownScaleFactor=2",
            "-dUseCropBox",
        ],
        &folder.join("page-%03d.png"),
        document,
    )
    .await?;
    let mut pages: Vec<_> = std::fs::read_dir(folder)?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("page-") && n.ends_with(".png"))
        })
        .collect();
    pages.sort();
    if pages.is_empty() {
        return Err(Unreadable::Document("no pages".into()));
    }
    Ok(pages)
}

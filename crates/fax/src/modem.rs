//! The fax modem, from the library spandsp: sound in, sound out, and a TIFF
//! file that is sent or received.

use std::cell::Cell;
use std::ffi::{CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr::NonNull;

#[repr(C)]
struct FaxState {
    _private: [u8; 0],
}

#[repr(C)]
struct T30State {
    _private: [u8; 0],
}

type PhaseE = extern "C" fn(*mut c_void, c_int);
type Frame = extern "C" fn(*mut c_void, bool, *const u8, c_int);

// `build.rs` links the library.
unsafe extern "C" {
    fn fax_init(state: *mut FaxState, calling_party: bool) -> *mut FaxState;
    fn fax_free(state: *mut FaxState) -> c_int;
    fn fax_rx(state: *mut FaxState, samples: *mut i16, length: c_int) -> c_int;
    fn fax_tx(state: *mut FaxState, samples: *mut i16, length: c_int) -> c_int;
    fn fax_set_transmit_on_idle(state: *mut FaxState, on: c_int);
    fn fax_get_t30_state(state: *mut FaxState) -> *mut T30State;
    fn t30_set_tx_ident(state: *mut T30State, ident: *const c_char) -> c_int;
    fn t30_set_tx_page_header_info(state: *mut T30State, text: *const c_char) -> c_int;
    fn t30_set_tx_file(state: *mut T30State, file: *const c_char, first: c_int, last: c_int);
    fn t30_set_rx_file(state: *mut T30State, file: *const c_char, last: c_int);
    fn t30_set_ecm_capability(state: *mut T30State, on: bool) -> c_int;
    fn t30_set_supported_modems(state: *mut T30State, modems: c_int) -> c_int;
    fn t30_set_supported_compressions(state: *mut T30State, compressions: c_int) -> c_int;
    fn t30_set_phase_e_handler(state: *mut T30State, handler: PhaseE, data: *mut c_void);
    fn t30_set_real_time_frame_handler(state: *mut T30State, handler: Frame, data: *mut c_void);
    fn t30_get_transfer_statistics(state: *mut T30State, statistics: *mut c_int);
    fn t30_terminate(state: *mut T30State);
}

// T30_SUPPORT_V27TER, V29 and V17: up to 14400 bit/s.
const MODEMS: c_int = 0x01 | 0x02 | 0x04;
// T4_COMPRESSION_T4_1D, T4_2D and T6.
const COMPRESSIONS: c_int = 0x02 | 0x04 | 0x08;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Done,
    /// Nobody at the other end speaks fax.
    NoFax,
    /// The code of spandsp.
    Failed(i32),
}

pub struct Modem {
    state: NonNull<FaxState>,
    /// The library writes the end here, so it needs a fixed place.
    end: Box<Cell<Option<End>>>,
    /// Bytes of the picture that were sent with error correction, all pages
    /// together. A fixed place, too.
    bytes: Box<Cell<u32>>,
    /// The page that is sent, and `bytes` when it began.
    page: (u32, u32),
    /// `bytes` at the last look.
    seen: u32,
    /// Samples since the page is out and only its confirmation is missing.
    waiting: u32,
}

// SAFETY: the library keeps no state per thread, and only `&mut self` leads
// to it.
unsafe impl Send for Modem {}

extern "C" fn ended(data: *mut c_void, code: c_int) {
    // SAFETY: `data` is the cell in `Modem::end`, which outlives the state.
    // The library calls this only from within the calls below.
    let end = unsafe { &*data.cast::<Cell<Option<End>>>() };
    end.set(Some(match code {
        0 => End::Done,
        // Timed out before or at the first message.
        2 | 3 => End::NoFax,
        code => End::Failed(code),
    }));
}

/// The percents for the data of a page.
const DATA: u64 = 90;
/// So many samples pass until a page is confirmed, about three seconds.
const CONFIRMATION: u32 = 3 * 8000;

/// The kind of frame that carries a piece of the picture.
const PICTURE: u8 = 0x06;
/// Address, control, kind and number come before the data.
const FRAME_HEAD: c_int = 4;

extern "C" fn framed(data: *mut c_void, incoming: bool, frame: *const u8, length: c_int) {
    // SAFETY: as in `ended`, with `Modem::bytes`; the frame is as long as said.
    if !incoming && length > FRAME_HEAD && unsafe { *frame.add(2) } == PICTURE {
        let bytes = unsafe { &*data.cast::<Cell<u32>>() };
        bytes.set(bytes.get() + (length - FRAME_HEAD) as u32);
    }
}

/// The library takes Latin letters without accents and cuts long texts.
fn text(value: &str, length: usize) -> CString {
    let plain: Vec<u8> = value
        .chars()
        .flat_map(|c| {
            match c {
                'ä' => "ae",
                'ö' => "oe",
                'ü' => "ue",
                'Ä' => "Ae",
                'Ö' => "Oe",
                'Ü' => "Ue",
                'ß' => "ss",
                ' '..='~' => return vec![c as u8],
                _ => "?",
            }
            .as_bytes()
            .to_vec()
        })
        .take(length)
        .collect();
    CString::new(plain).expect("no control characters")
}

fn path(file: &Path) -> std::io::Result<CString> {
    use std::os::unix::ffi::OsStrExt;
    // The library copies into a fixed field.
    let bytes = file.as_os_str().as_bytes();
    if bytes.len() > 250 {
        return Err(std::io::ErrorKind::InvalidFilename.into());
    }
    Ok(CString::new(bytes)?)
}

impl Modem {
    fn new(calling: bool) -> std::io::Result<Self> {
        // SAFETY: with a null pointer, the library allocates the state.
        let state = NonNull::new(unsafe { fax_init(std::ptr::null_mut(), calling) })
            .ok_or(std::io::ErrorKind::OutOfMemory)?;
        let modem = Self {
            state,
            end: Box::default(),
            bytes: Box::default(),
            page: (0, 0),
            seen: 0,
            waiting: 0,
        };
        let t30 = modem.t30();
        // SAFETY: both states are valid until `drop`, the cell as well.
        unsafe {
            fax_set_transmit_on_idle(state.as_ptr(), 1);
            t30_set_supported_modems(t30, MODEMS);
            t30_set_supported_compressions(t30, COMPRESSIONS);
            t30_set_ecm_capability(t30, true);
            t30_set_phase_e_handler(
                t30,
                ended,
                std::ptr::from_ref(&*modem.end).cast_mut().cast(),
            );
            t30_set_real_time_frame_handler(
                t30,
                framed,
                std::ptr::from_ref(&*modem.bytes).cast_mut().cast(),
            );
        }
        Ok(modem)
    }

    /// `ident` is the own fax number, `header` the name on top of each page.
    pub fn sending(file: &Path, ident: &str, header: &str) -> std::io::Result<Self> {
        let (modem, file) = (Self::new(true)?, path(file)?);
        let (ident, header) = (text(ident, 20), text(header, 50));
        // SAFETY: the library copies the texts.
        unsafe {
            t30_set_tx_ident(modem.t30(), ident.as_ptr());
            t30_set_tx_page_header_info(modem.t30(), header.as_ptr());
            t30_set_tx_file(modem.t30(), file.as_ptr(), -1, -1);
        }
        Ok(modem)
    }

    /// Takes a fax, for the pretend router.
    pub fn receiving(file: &Path) -> std::io::Result<Self> {
        let (modem, file) = (Self::new(false)?, path(file)?);
        // SAFETY: as above.
        unsafe { t30_set_rx_file(modem.t30(), file.as_ptr(), -1) };
        Ok(modem)
    }

    fn t30(&self) -> *mut T30State {
        // SAFETY: the state is valid; the result is a part of it.
        unsafe { fax_get_t30_state(self.state.as_ptr()) }
    }

    pub fn hear(&mut self, samples: &mut [i16]) {
        // SAFETY: the slice is as long as said.
        unsafe {
            fax_rx(
                self.state.as_ptr(),
                samples.as_mut_ptr(),
                samples.len() as c_int,
            )
        };
    }

    /// Fills the slice, with silence if there is nothing to say.
    pub fn speak(&mut self, samples: &mut [i16]) {
        // SAFETY: the slice is as long as said.
        let count = unsafe {
            fax_tx(
                self.state.as_ptr(),
                samples.as_mut_ptr(),
                samples.len() as c_int,
            )
        };
        samples[count.max(0) as usize..].fill(0);
        self.waiting = self.waiting.saturating_add(samples.len() as u32);
    }

    /// `t30_stats_t`, which is nothing but numbers.
    fn statistics(&self) -> [c_int; 64] {
        // Larger than the structure of any version.
        let mut statistics = [0; 64];
        // SAFETY: the library fills in 23 numbers.
        unsafe { t30_get_transfer_statistics(self.t30(), statistics.as_mut_ptr()) };
        statistics
    }

    /// Pages that went through so far.
    pub fn pages_sent(&self) -> u32 {
        self.statistics()[2].max(0) as u32
    }

    /// How far the current page is, in percent. 0 until it begins, and never
    /// 100: that is when it counts as sent. The data make up 90, the rest is
    /// the time until the other side confirms them.
    pub fn percent(&mut self) -> u8 {
        let numbers = self.statistics();
        let (page, bytes) = (numbers[2].max(0) as u32, self.bytes.get());
        if page != self.page.0 {
            // The first piece of a page is ready the moment the last page is
            // confirmed, so it counts from the look before.
            self.page = (page, self.seen);
            self.waiting = 0;
        }
        self.seen = bytes;
        let (part, whole) = if numbers[1] != 0 {
            // With error correction, the whole page is packed in advance.
            (bytes - self.page.1, numbers[15])
        } else {
            // Without, row by row.
            (numbers[14].max(0) as u32, numbers[9])
        };
        if whole <= 0 || part < whole as u32 {
            self.waiting = 0;
            return (u64::from(part) * DATA / whole.max(1) as u64).min(DATA) as u8;
        }
        (DATA as u32 + self.waiting * (99 - DATA as u32) / CONFIRMATION).min(99) as u8
    }

    pub fn end(&self) -> Option<End> {
        self.end.get()
    }

    /// The call is over. Without a proper end, that is a failure.
    pub fn hang_up(&mut self) {
        // SAFETY: the state is valid.
        unsafe { t30_terminate(self.t30()) };
    }
}

impl Drop for Modem {
    fn drop(&mut self) {
        // SAFETY: allocated by `fax_init`, and not used afterwards.
        unsafe { fax_free(self.state.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The percents of each page that a caller sees, in steps of 20 ms.
    fn sent(file: &Path, target: &Path, correct: bool) -> Vec<Vec<u8>> {
        let mut caller = Modem::sending(file, "1", "").unwrap();
        let mut called = Modem::receiving(target).unwrap();
        // SAFETY: the state is valid.
        unsafe { t30_set_ecm_capability(called.t30(), correct) };
        let mut pages = vec![Vec::new()];
        let (mut there, mut back) = ([0; 160], [0; 160]);
        for _ in 0..50 * 300 {
            caller.speak(&mut there);
            called.speak(&mut back);
            caller.hear(&mut back);
            called.hear(&mut there);
            if caller.end().is_some() {
                break;
            }
            pages.resize(caller.pages_sent() as usize + 1, Vec::new());
            pages.last_mut().unwrap().push(caller.percent());
        }
        assert_eq!(caller.end(), Some(End::Done));
        pages
    }

    #[tokio::test]
    async fn percent_within_a_page() {
        let folder = std::env::temp_dir().join(format!("kld-percent-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let source = folder.join("text.ps");
        // A full page, so there is something to send.
        let page = "0 1 60 { 12 mul 60 add 40 exch moveto (Klingeldraht faxt eine volle Seite \
                    mit vielen Zeilen, damit es dauert) show } for showpage\n";
        let head = "%!PS\n/Helvetica findfont 11 scalefont setfont\n";
        std::fs::write(&source, format!("{head}{page}{page}")).unwrap();
        let file = folder.join("fax.tif");
        crate::document::fax(&source, true, &file).await.unwrap();
        for correct in [true, false] {
            let pages = sent(&file, &folder.join("got.tif"), correct);
            for page in &pages[..2] {
                assert!(page.is_sorted(), "{correct}: {page:?}");
                let mut steps = page.clone();
                steps.dedup();
                assert_eq!(steps[0], 0, "{correct}");
                // Neither a jump at the end nor a long wait there.
                assert!(
                    (95..=99).contains(steps.last().unwrap()),
                    "{correct}: {steps:?}"
                );
                let full = page.iter().filter(|p| **p == 99).count();
                assert!(full < 25, "{correct}: {full} times 20 ms at the end");
                assert!(steps.len() > 20, "{correct}: {steps:?}");
            }
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn plain_letters() {
        assert_eq!(text("Jörg Weiß €\n", 50).as_bytes(), b"Joerg Weiss ??");
        assert_eq!(text("+49 30 23125 000 1234", 20).as_bytes().len(), 20);
    }
}

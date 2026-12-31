//! The test fax: a page that goes from one own number to another.

use std::rc::Rc;

use gtk::glib;
use klingeldraht_core::calls::Call;
use klingeldraht_core::faxes;
use klingeldraht_core::number::Region;

use crate::app::{App, State};
use crate::fax_send::{self, Draft, Preset};
use crate::settings;
use crate::text::t;

/// From `testpage/build.py`.
const PAGE: &[u8] = include_bytes!("../../../testpage/testpage-a4-linux-fax.pdf");

/// Own numbers as the router names them.
#[derive(Debug, PartialEq, Eq)]
pub struct Route {
    pub from: String,
    pub to: String,
}

/// The receiver is where the last fax came in; without one it is a guess,
/// as the router does not tell which number its fax function has.
fn route(calls: &[Call], numbers: &[String], sender: &str, region: &Region) -> Option<Route> {
    let same = |a: &str, b: &str| a == b || region.normalize(a) == region.normalize(b);
    let last = calls
        .iter()
        .filter(|c| faxes::is_received(c))
        .filter_map(|c| c.line.as_deref())
        .find_map(|line| numbers.iter().find(|n| same(n, line)));
    let to = last.or_else(|| numbers.iter().rev().find(|n| *n != sender))?;
    let from = numbers
        .iter()
        .find(|n| *n == sender && *n != to)
        .or_else(|| numbers.iter().find(|n| *n != to))?;
    Some(Route {
        from: from.clone(),
        to: to.clone(),
    })
}

/// With area code: some providers do not take a number without.
fn national(number: &str, region: &Region) -> String {
    match region.normalize(number) {
        Some(full) if full.starts_with("00") => full
            .strip_prefix(&format!("00{}", region.country))
            .map_or(full.clone(), |rest| format!("0{rest}")),
        _ => number.to_owned(),
    }
}

/// Where the test fax goes, or why there can be none now.
pub fn ready(state: &State) -> Result<Route, String> {
    let data = state
        .data
        .as_ref()
        .filter(|_| state.error.is_none())
        .ok_or_else(|| t("Connect to the router first"))?;
    let route = route(
        &data.calls,
        &data.numbers,
        &settings::fax().line,
        &data.region,
    )
    .ok_or_else(|| t("Needs two phone numbers of your own"))?;
    if glib::find_program_in_path("gs").is_none() {
        return Err(t("Ghostscript is missing, faxes need it."));
    }
    match state.capi {
        Some(true) => Ok(Route {
            to: national(&route.to, &data.region),
            ..route
        }),
        Some(false) => Err(crate::fax::failure(&klingeldraht_fax::Failure::NoCapi)),
        None => Err(t("Checking the router…")),
    }
}

/// Opens the dialog with the page. Only its button sends.
pub fn open(app: &Rc<App>) {
    let route = match ready(&app.state.borrow()) {
        Ok(route) => route,
        Err(reason) => return app.toast(&reason),
    };
    match Draft::from_bytes(PAGE, &t("Test Page")) {
        Ok(draft) => fax_send::open(
            app,
            draft,
            Some(Preset {
                number: route.to,
                line: Some(route.from),
                test: true,
            }),
        ),
        Err(e) => {
            eprintln!("klingeldraht: test page: {e}");
            app.toast(&t("The document cannot be read"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use klingeldraht_core::calls::{Kind, Medium};

    fn fax(line: &str) -> Call {
        Call {
            id: 1,
            kind: Kind::Incoming,
            medium: Medium::Fax,
            port: 0,
            number: None,
            name: None,
            line: Some(line.into()),
            device: None,
            date: None,
            minutes: 1,
            path: None,
        }
    }

    #[test]
    fn routes() {
        let region = Region {
            country: "49".into(),
            area: "30".into(),
        };
        let own = ["23125014".to_owned(), "23125015".to_owned()];
        let find = |calls: &[Call], own: &[String], sender| {
            route(calls, own, sender, &region).map(|r| (r.from, r.to))
        };
        let way = |from: &str, to: &str| Some((from.to_owned(), to.to_owned()));
        // Where faxes arrive, even if faxes are sent from there, too.
        let calls = [fax("03023125014")];
        assert_eq!(find(&calls, &own, ""), way("23125015", "23125014"));
        assert_eq!(find(&calls, &own, "23125014"), way("23125015", "23125014"));
        // No fax yet, or on a number that is gone.
        assert_eq!(find(&[], &own, ""), way("23125014", "23125015"));
        assert_eq!(find(&[], &own, "23125015"), way("23125015", "23125014"));
        assert_eq!(find(&[fax("99")], &own, ""), way("23125014", "23125015"));
        // One number is busy with sending.
        assert_eq!(find(&calls, &own[..1], ""), None);
        assert_eq!(find(&calls, &[], ""), None);
        assert_eq!(national("23125014", &region), "03023125014");
        assert_eq!(national("23125014", &Region::default()), "23125014");
    }
}

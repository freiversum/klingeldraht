//! The internet connection: state, rates, addresses, quality of the line.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use gtk::glib;
use klingeldraht_core::internet::{Carrier, Internet, Line, Rates};

use crate::app::{self, App, State};
use crate::columns::Columns;
use crate::rows;
use crate::text::{self, fill, t};
use crate::usage::Usage;
use crate::vpn;

/// The curve starts with half a minute and grows to two, in steps of the
/// interval between two values.
const SHORTEST: f64 = 6.0;
const LONGEST: f64 = 24.0;
/// How far the curve runs behind, so there is always a next value to move to.
const DELAY: f64 = 1.2;
/// A few more than are visible.
pub const HISTORY: usize = 28;

pub struct Page {
    pub view: adw::ToolbarView,
    state: adw::ActionRow,
    settings: gtk::Button,
    limit: gtk::Label,
    graph: Graph,
    addresses: Group,
    line: Group,
    vpn: vpn::Group,
    pub usage: Rc<Usage>,
}

/// Rows with a name and a value, only made anew when a name changes.
struct Group {
    group: adw::PreferencesGroup,
    rows: RefCell<Vec<(String, adw::ActionRow)>>,
}

impl Group {
    fn new(title: &str) -> Self {
        Self {
            group: adw::PreferencesGroup::builder()
                .title(title)
                .visible(false)
                .build(),
            rows: RefCell::default(),
        }
    }

    fn show(&self, values: &[(String, String)], copy: bool) {
        self.group.set_visible(!values.is_empty());
        let mut rows = self.rows.borrow_mut();
        if rows
            .iter()
            .map(|(n, r)| (n.clone(), r.subtitle().unwrap_or_default().to_string()))
            .eq(values.iter().cloned())
        {
            return;
        }
        for (_, row) in rows.drain(..) {
            self.group.remove(&row);
        }
        for (name, value) in values {
            let row = if copy {
                rows::property(name, value)
            } else {
                adw::ActionRow::builder()
                    .title(name)
                    .subtitle(value)
                    .css_classes(["property"])
                    .use_markup(false)
                    .build()
            };
            self.group.add(&row);
            rows.push((name.clone(), row));
        }
    }
}

fn carrier(carrier: Carrier) -> Option<String> {
    Some(match carrier {
        Carrier::Dsl => t("DSL"),
        Carrier::Fiber => t("Fiber"),
        Carrier::Cable => t("Cable"),
        Carrier::Mobile => t("Mobile network"),
        Carrier::Ethernet => t("Through another modem"),
        Carrier::Unknown => return None,
    })
}

pub fn summary(internet: &Internet) -> String {
    if internet.connected {
        t("Connected")
    } else {
        t("Not connected")
    }
}

/// What kind of connection, and since when.
pub fn details(internet: &Internet) -> Vec<String> {
    let mut details: Vec<_> = carrier(internet.carrier).into_iter().collect();
    if internet.connected {
        details.push(text::since(internet.uptime));
    }
    details
}

impl Page {
    pub fn new(app: &Rc<App>) -> Self {
        let state = adw::ActionRow::builder()
            .title(t("Loading…"))
            .use_markup(false)
            .build();
        state.add_prefix(&gtk::Image::from_icon_name(
            "network-transmit-receive-symbolic",
        ));
        let limit = gtk::Label::builder()
            .css_classes(["dimmed", "numeric"])
            .justify(gtk::Justification::Right)
            .build();
        state.add_suffix(&limit);
        let settings = rows::router_button("network/settings");
        settings.set_visible(false);
        state.add_suffix(&settings);
        let graph = Graph::new(110);
        let top = adw::PreferencesGroup::new();
        top.add(&state);
        top.add(&graph.row);
        let addresses = Group::new(&t("Addresses"));
        let line = Group::new(&t("Line"));
        let content = Columns::new();
        content.add(&top);
        let vpn = vpn::Group::new(app);
        content.add(&vpn.group);
        let usage = Usage::new();
        content.add(&usage.volume);
        content.add(&addresses.group);
        content.add(&line.group);
        content.add(&usage.log);
        let view = adw::ToolbarView::new();
        let header = adw::HeaderBar::new();
        header.pack_end(&usage.menu);
        view.add_top_bar(&header);
        view.set_content(Some(&content.view));
        Self {
            view,
            state,
            settings,
            limit,
            graph,
            addresses,
            line,
            vpn,
            usage,
        }
    }

    pub fn update(&self, state: &State) {
        self.vpn.update(&state.vpn);
        self.graph.row.set_visible(state.internet.is_some());
        self.graph.show(&state.rates);
        self.settings
            .set_visible(state.internet.is_none() && state.internet_failed);
        let line = state.home.as_ref().and_then(|h| h.line);
        self.line
            .show(&line.map(quality).unwrap_or_default(), false);
        let Some(internet) = &state.internet else {
            self.addresses.show(&[], true);
            self.limit.set_visible(false);
            if state.internet_failed {
                self.state
                    .set_title(&t("The router says nothing about the connection"));
                self.state.set_subtitle(&t(
                    "In the network settings of the router, allow that status information is sent over UPnP.",
                ));
            } else {
                self.state.set_title(&t("Loading…"));
                self.state.set_subtitle("");
            }
            return;
        };
        self.state.set_title(&summary(internet));
        self.state.set_subtitle(&rows::join(&details(internet)));
        self.limit
            .set_visible(internet.connected && internet.max_down > 0);
        self.limit.set_label(&format!(
            "↓ {}\n↑ {}",
            text::bits(internet.max_down),
            text::bits(internet.max_up)
        ));
        let mut addresses: Vec<_> = [
            (t("IPv4 Address"), &internet.ipv4),
            (t("IPv6 Address"), &internet.ipv6),
            (t("IPv6 Prefix"), &internet.prefix),
        ]
        .into_iter()
        .filter_map(|(name, value)| Some((name, value.clone()?)))
        .collect();
        let name = |n: &String| (t("Reachable From Outside As"), n.clone());
        addresses.extend(state.outside.iter().map(name));
        self.addresses.show(&addresses, true);
    }
}

fn quality(line: Line) -> Vec<(String, String)> {
    match line {
        Line::Fiber { received, sent } => {
            let level = |value: i32| {
                let tenths = (f64::from(value) / 100.0).round() as i64;
                fill(&t("{} dBm"), &text::tenths(tenths))
            };
            vec![
                (t("Received Light"), level(received)),
                (t("Sent Light"), level(sent)),
            ]
        }
        Line::Dsl {
            margin,
            attenuation,
            crc_errors,
        } => {
            let pair = |(down, up): (u32, u32)| {
                format!(
                    "↓ {} · ↑ {}",
                    fill(&t("{} dB"), &text::tenths(down.into())),
                    fill(&t("{} dB"), &text::tenths(up.into()))
                )
            };
            vec![
                (t("Noise Margin"), pair(margin)),
                (t("Attenuation"), pair(attenuation)),
                (t("CRC Errors"), crc_errors.to_string()),
            ]
        }
    }
}

pub struct Graph {
    pub row: adw::PreferencesRow,
    area: gtk::DrawingArea,
    down: gtk::Label,
    up: gtk::Label,
    peak: gtk::Label,
    curve: Rc<Curve>,
}

/// Round numbers for the upper edge: 1, 2 or 5 times a power of ten.
fn scale(peak: u64) -> u64 {
    let mut step = 125_000; // 1 Mbit/s
    loop {
        for factor in [1, 2, 5] {
            if peak <= step * factor {
                return step * factor;
            }
        }
        step *= 10;
    }
}

/// The slope at each point of a smooth curve that never leaves the range of
/// its neighbours (Fritsch and Carlson), so no rate looks higher than it was.
fn slopes(points: &[(f64, f64)]) -> Vec<f64> {
    let secants: Vec<f64> = points
        .windows(2)
        .map(|p| (p[1].1 - p[0].1) / (p[1].0 - p[0].0).max(f64::EPSILON))
        .collect();
    (0..points.len())
        .map(|i| {
            let before = i.checked_sub(1).and_then(|i| secants.get(i));
            match (before, secants.get(i)) {
                (Some(a), Some(b)) if a * b > 0.0 => 2.0 * a * b / (a + b),
                (Some(_), Some(_)) => 0.0,
                (Some(a), None) | (None, Some(a)) => *a,
                (None, None) => 0.0,
            }
        })
        .collect()
}

fn trace(cairo: &gtk::cairo::Context, points: &[(f64, f64)]) {
    let slopes = slopes(points);
    for (i, &(x, y)) in points.iter().enumerate() {
        if i == 0 {
            cairo.move_to(x, y);
            continue;
        }
        let (px, py) = points[i - 1];
        let third = (x - px) / 3.0;
        cairo.curve_to(
            px + third,
            py + slopes[i - 1] * third,
            x - third,
            y - slopes[i] * third,
            x,
            y,
        );
    }
}

#[derive(Default)]
struct Curve {
    rates: RefCell<VecDeque<(Instant, Rates)>>,
    /// The upper edge as drawn, on its way to the right one.
    top: Cell<f64>,
    drawn: Cell<Option<Instant>>,
}

impl Curve {
    fn peak(&self) -> u64 {
        let rates = self.rates.borrow();
        rates
            .iter()
            .map(|(_, r)| r.down.max(r.up))
            .max()
            .unwrap_or(0)
    }

    /// The visible time, in intervals.
    fn span(&self, now: Instant) -> f64 {
        let first = self.rates.borrow().front().map(|(at, _)| *at);
        let age = first.map_or(0.0, |at| {
            now.saturating_duration_since(at).as_secs_f64() / app::interval().as_secs_f64()
        });
        (age - DELAY).clamp(SHORTEST, LONGEST)
    }

    fn draw(&self, area: &gtk::DrawingArea, cairo: &gtk::cairo::Context, size: (i32, i32)) {
        let (width, height) = (f64::from(size.0), f64::from(size.1));
        let text = area.color();
        let accent = adw::StyleManager::default().accent_color_rgba();
        let color = |c: &gtk::gdk::RGBA, alpha: f64| {
            cairo.set_source_rgba(c.red().into(), c.green().into(), c.blue().into(), alpha);
        };
        cairo.set_line_width(1.0);
        color(&text, 0.12);
        for part in 0..=2 {
            let y = (f64::from(part) * (height - 1.0) / 2.0).floor() + 0.5;
            cairo.move_to(0.0, y);
            cairo.line_to(width, y);
        }
        let _ = cairo.stroke();

        let rates = self.rates.borrow();
        let Some((newest, _)) = rates.back() else {
            return;
        };
        let interval = app::interval().as_secs_f64();
        let now = Instant::now();
        let target = scale(self.peak()) as f64;
        let moving = area.settings().is_gtk_enable_animations();
        let (edge, delay) = if moving { (now, DELAY) } else { (*newest, 0.0) };
        let top = match self.drawn.replace(Some(now)) {
            Some(last) if moving && self.top.get() > 0.0 => {
                let step = 1.0 - (-(now - last).as_secs_f64() / 0.25).exp();
                self.top.get() + (target - self.top.get()) * step
            }
            _ => target,
        };
        self.top.set(top);
        let span = self.span(edge);
        let points = |value: fn(&Rates) -> u64| -> Vec<(f64, f64)> {
            rates
                .iter()
                .map(|(at, rate)| {
                    let age = if *at > edge {
                        0.0
                    } else {
                        (edge - *at).as_secs_f64() / interval
                    };
                    let x = width * (1.0 - (age - delay) / span);
                    let y = (height - 1.5) - (value(rate) as f64 / top) * (height - 3.0);
                    (x, y)
                })
                .collect()
        };
        let down = points(|r| r.down);
        let up = points(|r| r.up);
        cairo.rectangle(0.0, 0.0, width, height);
        cairo.clip();
        cairo.set_line_join(gtk::cairo::LineJoin::Round);
        cairo.set_line_width(2.0);
        trace(cairo, &down);
        if let (Some(first), Some(last)) = (down.first(), down.last()) {
            cairo.line_to(last.0, height);
            cairo.line_to(first.0, height);
            cairo.close_path();
        }
        color(&accent, 0.15);
        let _ = cairo.fill();
        trace(cairo, &down);
        color(&accent, 1.0);
        let _ = cairo.stroke();
        trace(cairo, &up);
        color(&text, 0.6);
        let _ = cairo.stroke();
    }
}

impl Graph {
    /// A low one leaves out how long and how high it is.
    pub fn new(height: i32) -> Self {
        let curve: Rc<Curve> = Rc::default();
        let area = gtk::DrawingArea::builder()
            .content_height(height)
            .hexpand(true)
            .accessible_role(gtk::AccessibleRole::Img)
            .build();
        area.set_draw_func({
            let curve = curve.clone();
            move |area, cairo, width, height| curve.draw(area, cairo, (width, height))
        });
        // Only runs while the page is visible. The curve moves a few pixels a
        // second, so not every frame is needed.
        area.add_tick_callback({
            let curve = curve.clone();
            move |area, _| {
                let due = curve
                    .drawn
                    .get()
                    .is_none_or(|at| at.elapsed() >= Duration::from_millis(30));
                if due && area.settings().is_gtk_enable_animations() {
                    area.queue_draw();
                }
                glib::ControlFlow::Continue
            }
        });
        let label = |classes: &[&str]| {
            gtk::Label::builder()
                .xalign(0.0)
                .css_classes(classes.iter().map(|c| (*c).to_owned()).collect::<Vec<_>>())
                .build()
        };
        let down = label(&["accent", "heading", "numeric"]);
        let up = label(&["dimmed", "heading", "numeric"]);
        let peak = label(&["dimmed", "caption", "numeric"]);
        let legend = adw::WrapBox::builder()
            .child_spacing(18)
            .line_spacing(3)
            .build();
        legend.append(&down);
        legend.append(&up);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(9)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        content.append(&legend);
        content.append(&area);
        peak.set_visible(height >= 100);
        content.append(&peak);
        let row = adw::PreferencesRow::builder()
            .activatable(false)
            .focusable(false)
            .child(&content)
            .build();
        Self {
            row,
            area,
            down,
            up,
            peak,
            curve,
        }
    }

    pub fn show(&self, rates: &VecDeque<(Instant, Rates)>) {
        self.curve.rates.replace(rates.clone());
        let now = rates.back().map(|(_, r)| *r).unwrap_or_default();
        self.down
            .set_label(&fill(&t("Download {}"), &text::bits(now.down * 8)));
        self.up
            .set_label(&fill(&t("Upload {}"), &text::bits(now.up * 8)));
        let seconds = self.curve.span(Instant::now()) * 5.0;
        let peak = fill(
            &fill(
                &t("Last {} seconds, upper edge {}"),
                &format!("{seconds:.0}"),
            ),
            &text::bits(scale(self.curve.peak()) * 8),
        );
        self.peak.set_label(&peak);
        self.area
            .update_property(&[gtk::accessible::Property::Label(&format!(
                "{}, {}",
                self.down.label(),
                self.up.label()
            ))]);
        self.area.queue_draw();
    }
}

#[cfg(test)]
mod tests {
    use super::{scale, slopes};

    #[test]
    fn smooth_without_overshoot() {
        let points = [(0.0, 5.0), (1.0, 5.0), (2.0, 9.0), (3.0, 1.0), (4.0, 0.0)];
        let slopes = slopes(&points);
        // Flat at the plateau and at the peak.
        assert_eq!(slopes[..3], [0.0; 3]);
        // Steep enough to stay smooth, at most three times the flatter side.
        assert!(slopes[3] < 0.0 && slopes[3] > -3.0, "{slopes:?}");
        assert!(super::slopes(&points[..1]) == [0.0]);
    }

    #[test]
    fn edges() {
        for (peak, top) in [
            (0, 1),
            (125_000, 1),
            (125_001, 2),
            (10_525_000, 100),
            (30_000_000, 500),
        ] {
            assert_eq!(scale(peak), top * 125_000, "{peak}");
        }
    }
}

//! A list and what is chosen in it: next to each other in a wide window, one
//! after the other in all others.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

/// Tag of a page that could not load. Choosing its row tries again.
pub const FAILED: &str = "failed";
/// Class of rows that only the user may open, because that changes something.
pub const UNREAD: &str = "unread";
const ARROW: &str = "duo-arrow";
const KEY: &str = "duo:";

/// Icons start below the title of their group, and the background of a row
/// reaches as far as in the sidebar. Titles at the top of two columns are in
/// line, whether they are the first ones or have a description. `even`: also
/// if some have a button.
const STYLE: &str = "
.columns > preferencesgroup:first-child box.header { margin-top: 6px; }
.columns > preferencesgroup box.header:not(.single-line) { margin-top: 8px; }
.columns.even > preferencesgroup box.header { margin-top: 0; min-height: 34px; }
.duo-list { margin: 0 -12px; padding: 0; }
.duo-list > row { margin: 2px 6px; padding: 0; }
.duo-list > row > box.header { margin: 0 6px; }
";

pub struct Duo {
    pub view: adw::NavigationSplitView,
    list: gtk::Widget,
    empty: adw::NavigationPage,
    chosen: RefCell<Option<String>>,
    /// The first row is being opened, and not by the user.
    auto: Cell<bool>,
}

/// Makes the row one that opens something. `key` finds it again after the
/// list was filled anew.
pub fn set_key(row: &impl IsA<gtk::Widget>, key: &str) {
    row.set_widget_name(&format!("{KEY}{key}"));
}

/// Shows that a row opens a page. Not needed next to that page.
pub fn arrow() -> gtk::Image {
    let image = gtk::Image::from_icon_name("go-next-symbolic");
    image.set_widget_name(ARROW);
    image
}

fn walk(widget: &gtk::Widget, run: &mut impl FnMut(&gtk::Widget)) {
    run(widget);
    let mut child = widget.first_child();
    while let Some(widget) = child {
        walk(&widget, run);
        child = widget.next_sibling();
    }
}

/// Once at the start.
pub fn style() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(STYLE);
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

impl Duo {
    /// `title` and `icon` stand in for the page while nothing is chosen.
    pub fn new(name: &str, list: &impl IsA<gtk::Widget>, icon: &str, title: &str) -> Rc<Self> {
        let status = adw::StatusPage::builder()
            .icon_name(icon)
            .title(title)
            .build();
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
        view.set_content(Some(&status));
        let empty = adw::NavigationPage::new(&view, title);
        let view = adw::NavigationSplitView::builder()
            .sidebar(&adw::NavigationPage::new(list, name))
            .content(&empty)
            .min_sidebar_width(360.0)
            .max_sidebar_width(420.0)
            .sidebar_width_fraction(0.33)
            .collapsed(true)
            .build();
        let this = Rc::new(Self {
            view,
            list: list.clone().upcast(),
            empty,
            chosen: RefCell::default(),
            auto: Cell::default(),
        });
        // The looks change on every page, the rows only on some.
        this.connect_wide(|| {});
        let weak = Rc::downgrade(&this);
        list.connect_map(move |_| {
            if let Some(this) = weak.upgrade() {
                this.settle();
            }
        });
        this
    }

    pub fn is_wide(&self) -> bool {
        !self.view.is_collapsed()
    }

    pub fn chosen(&self) -> Option<String> {
        self.chosen.borrow().clone()
    }

    pub fn is_auto(&self) -> bool {
        self.auto.get()
    }

    /// Runs `fill` whenever the window becomes wide or is no longer.
    pub fn connect_wide(self: &Rc<Self>, fill: impl Fn() + 'static) {
        let (weak, fill) = (Rc::downgrade(self), Rc::new(fill));
        self.view.connect_collapsed_notify(move |_| {
            // Not while the window hands out its space.
            let (weak, fill) = (weak.clone(), fill.clone());
            glib::idle_add_local_once(move || {
                if let Some(this) = weak.upgrade() {
                    this.refill(|| fill());
                }
            });
        });
    }

    /// Whether this is what can be seen next to the list.
    pub fn shows(&self, key: &str) -> bool {
        self.is_wide()
            && self.chosen.borrow().as_deref() == Some(key)
            && self.view.content().and_then(|p| p.tag()).as_deref() != Some(FAILED)
    }

    pub fn open(&self, key: &str, page: &adw::NavigationPage) {
        self.chosen.replace(Some(key.to_owned()));
        self.view.set_content(Some(page));
        // Chosen by the app, a smaller window goes back to the list.
        self.view.set_show_content(!self.auto.get());
        self.mark();
    }

    /// What was open is gone.
    pub fn close(self: &Rc<Self>) {
        self.chosen.replace(None);
        self.view.set_show_content(false);
        if self.is_wide() {
            self.view.set_content(Some(&self.empty));
        }
        self.mark();
        self.settle();
    }

    /// Fills the list anew and keeps the focus on its row.
    pub fn refill(self: &Rc<Self>, fill: impl FnOnce()) {
        let mut focused = None;
        walk(&self.list, &mut |w| {
            if w.widget_name().starts_with(KEY) && w.has_focus() {
                focused = Some(w.widget_name());
            }
        });
        fill();
        self.mark();
        if let Some(name) = focused {
            walk(&self.list, &mut |w| {
                if w.widget_name() == name {
                    w.grab_focus();
                }
            });
        }
        self.settle();
    }

    /// Looks like a sidebar next to the page, and like any list without.
    fn mark(&self) {
        let wide = self.is_wide();
        let chosen = self.chosen.borrow();
        walk(&self.list, &mut |widget| {
            let name = widget.widget_name();
            if name == ARROW {
                widget.set_visible(!wide);
            }
            let Some(key) = name.strip_prefix(KEY) else {
                return;
            };
            if let Some(list) = widget.parent().and_downcast::<gtk::ListBox>() {
                let (boxed, side) = (["boxed-list"], ["navigation-sidebar", "duo-list"]);
                let (old, new) = if wide {
                    (&boxed[..], &side[..])
                } else {
                    (&side[..], &boxed[..])
                };
                old.iter().for_each(|c| list.remove_css_class(c));
                new.iter().for_each(|c| list.add_css_class(c));
            }
            let here = wide && chosen.as_deref() == Some(key);
            if here {
                widget.set_state_flags(gtk::StateFlags::SELECTED, false);
            } else {
                widget.unset_state_flags(gtk::StateFlags::SELECTED);
            }
            widget.update_state(&[gtk::accessible::State::Selected(Some(here))]);
        });
    }

    /// Opens the first row, so that a wide window is not half empty.
    fn settle(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            let Some(this) = weak.upgrade() else {
                return;
            };
            if !this.is_wide() || this.chosen.borrow().is_some() || !this.list.is_mapped() {
                return;
            }
            let mut first = None;
            walk(&this.list, &mut |w| {
                if first.is_none() && w.is_mapped() && w.widget_name().starts_with(KEY) {
                    first = Some(w.clone());
                }
            });
            if let Some(row) = first.filter(|r| !r.has_css_class(UNREAD)) {
                this.auto.set(true);
                row.activate();
                this.auto.set(false);
            }
        });
    }
}

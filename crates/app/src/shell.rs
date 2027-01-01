//! The main page: sidebar and the page picked in it.

use std::rc::Rc;

use adw::prelude::*;
use gtk::gio;
use klingeldraht_core::faxes::Archive;
use klingeldraht_core::news::Item;
use klingeldraht_core::record::Record;

use crate::app::{App, State};
use crate::calls::Calls;
use crate::config;
use crate::contacts::Contacts;
use crate::devices::Devices;
use crate::duo::Duo;
use crate::fax::{Faxes, Job};
use crate::home::Home;
use crate::internet;
use crate::messages::Messages;
use crate::rows;
use crate::text::t;
use crate::wifi::Wifi;

/// Positions in the sidebar.
pub const OVERVIEW: u32 = 0;
pub const CALLS: u32 = 1;
pub const MESSAGES: u32 = 2;
pub const FAX: u32 = 3;
pub const CONTACTS: u32 = 4;
pub const DEVICES: u32 = 5;
pub const WIFI: u32 = 6;
pub const INTERNET: u32 = 7;
pub const SETTINGS: u32 = 8;

pub struct Shell {
    pub page: adw::NavigationPage,
    pub split: adw::NavigationSplitView,
    sidebar: adw::Sidebar,
    missed: gtk::Label,
    unheard: gtk::Label,
    unseen: gtk::Label,
    home: Home,
    pub calls: Rc<Calls>,
    pub messages: Rc<Messages>,
    pub faxes: Faxes,
    pub contacts: Rc<Contacts>,
    pub devices: Rc<Devices>,
    wifi: Wifi,
    internet: internet::Page,
    config: config::Page,
}

impl Shell {
    pub fn new(app: &Rc<App>) -> Self {
        let home = Home::new(app);
        let calls = Calls::new(app);
        let messages = Messages::new();
        let faxes = Faxes::new();
        let contacts = Contacts::new(app);
        let devices = Devices::new();
        let wifi = Wifi::new(app);
        let internet = internet::Page::new(app);
        let config = config::Page::new(app);

        let sidebar = adw::Sidebar::new();
        let telephone = adw::SidebarSection::new();
        let network = adw::SidebarSection::new();
        let settings = adw::SidebarSection::new();
        let count = || {
            gtk::Label::builder()
                .css_classes(["accent", "numeric"])
                .build()
        };
        let (missed, unheard, unseen) = (count(), count(), count());
        missed.set_visible(false);
        let stack = gtk::Stack::new();
        let pages: [(&str, String, &gtk::Widget); 9] = [
            ("user-home-symbolic", t("Overview"), home.view.upcast_ref()),
            (
                "phone-old-symbolic",
                t("Calls"),
                calls.duo.view.upcast_ref(),
            ),
            (
                "audio-input-microphone-symbolic",
                t("Answering Machine"),
                messages.view.upcast_ref(),
            ),
            ("printer-symbolic", t("Fax"), faxes.duo.view.upcast_ref()),
            (
                "x-office-address-book-symbolic",
                t("Phone Book"),
                contacts.duo.view.upcast_ref(),
            ),
            (
                "network-workgroup-symbolic",
                t("Devices"),
                devices.duo.view.upcast_ref(),
            ),
            (
                "network-wireless-symbolic",
                t("Wi-Fi"),
                wifi.view.upcast_ref(),
            ),
            (
                "network-transmit-receive-symbolic",
                t("Internet"),
                internet.view.upcast_ref(),
            ),
            (
                "preferences-system-symbolic",
                t("Router Settings"),
                config.view.upcast_ref(),
            ),
        ];
        for (icon, title, view) in pages {
            let item = adw::SidebarItem::builder()
                .icon_name(icon)
                .title(&title)
                .build();
            if icon == "phone-old-symbolic" {
                item.set_suffix(Some(&missed));
            }
            if icon == "audio-input-microphone-symbolic" {
                item.set_suffix(Some(&unheard));
            }
            if icon == "printer-symbolic" {
                item.set_suffix(Some(&unseen));
            }
            if icon.starts_with("network-") {
                network.append(item);
            } else if icon.starts_with("preferences-") {
                settings.append(item);
            } else {
                telephone.append(item);
            }
            stack.add_titled(view, Some(&title), &title);
        }
        sidebar.append(telephone);
        sidebar.append(network);
        sidebar.append(settings);

        let menu = gio::Menu::new();
        let first = gio::Menu::new();
        first.append(Some(&t("Refresh")), Some("app.refresh"));
        first.append(Some(&t("Disconnect from Router…")), Some("app.forget"));
        menu.append_section(None, &first);
        let last = gio::Menu::new();
        last.append(Some(&t("Preferences")), Some("app.preferences"));
        last.append(Some(&t("Keyboard Shortcuts")), Some("app.shortcuts"));
        last.append(Some(&t("About Klingeldraht")), Some("app.about"));
        menu.append_section(None, &last);
        rows::add_keys(&menu);
        let header = adw::HeaderBar::new();
        header.pack_end(
            &gtk::MenuButton::builder()
                .icon_name("open-menu-symbolic")
                .tooltip_text(t("Main Menu"))
                .menu_model(&menu)
                .primary(true)
                .build(),
        );
        let side = adw::ToolbarView::new();
        side.add_top_bar(&header);
        side.set_content(Some(&sidebar));

        let content = adw::NavigationPage::new(&stack, &t("Overview"));
        let split = adw::NavigationSplitView::builder()
            .sidebar(&adw::NavigationPage::new(&side, "Klingeldraht"))
            .content(&content)
            .min_sidebar_width(200.0)
            .max_sidebar_width(260.0)
            .show_content(true)
            .build();
        // Collapsed, the sidebar is a page of its own and shows no selection.
        split
            .bind_property("collapsed", &sidebar, "mode")
            .transform_to(|_, collapsed: bool| {
                Some(if collapsed {
                    adw::SidebarMode::Page
                } else {
                    adw::SidebarMode::Sidebar
                })
            })
            .sync_create()
            .build();
        sidebar.connect_selected_notify({
            let (stack, messages, app) = (stack.clone(), messages.clone(), app.clone());
            move |sidebar| {
                if let Some(item) = sidebar.selected_item() {
                    let title = item.title().unwrap_or_default();
                    stack.set_visible_child_name(&title);
                    content.set_title(&title);
                    if sidebar.selected() != MESSAGES {
                        messages.stop();
                    }
                    app.follow(Some(sidebar.selected()));
                }
            }
        });
        sidebar.connect_activated({
            let split = split.clone();
            move |sidebar, position| {
                sidebar.set_selected(position);
                split.set_show_content(true);
            }
        });
        Self {
            page: adw::NavigationPage::new(&split, "Klingeldraht"),
            split,
            sidebar,
            missed,
            unheard,
            unseen,
            home,
            calls,
            messages,
            faxes,
            contacts,
            devices,
            wifi,
            internet,
            config,
        }
    }

    /// The pages with a list and what is chosen in it.
    pub fn duos(&self) -> [&Rc<Duo>; 4] {
        [
            &self.calls.duo,
            &self.faxes.duo,
            &self.contacts.duo,
            &self.devices.duo,
        ]
    }

    /// Takes away what belongs to the old router.
    pub fn close(&self) {
        self.calls.close();
        self.contacts.close();
        self.faxes.duo.close();
        self.devices.duo.close();
    }

    pub fn position(&self) -> u32 {
        self.sidebar.selected()
    }

    pub fn update_talks(&self, state: &State) {
        self.home.update_talks(state);
        self.calls.update_talks(state);
    }

    /// The missed calls the user has not looked at.
    pub fn update_missed(&self, count: usize) {
        self.missed.set_label(&count.to_string());
        self.missed.set_visible(count > 0);
    }

    pub fn update_network(&self, state: &State) {
        self.home.update_network(state);
        self.devices.update(state);
        self.wifi.update(state);
        self.internet.update(state);
        self.config.update(state);
    }

    /// Whether there are calls in the archive to delete.
    pub fn update_archive(&self, filled: bool) {
        self.calls.update_archive(filled);
    }

    /// `None` while nothing is recorded.
    pub fn update_record(&self, state: &State, record: Option<&Record>, filled: bool) {
        self.home.update_record(state, record);
        self.internet.usage.update(record, filled);
    }

    pub fn update_news(&self, items: Vec<Item>) {
        self.home.update_news(items);
    }

    pub fn update_config(&self, state: &State) {
        self.home.update_config(state);
        self.config.update(state);
    }

    pub fn adopt_config(&self, state: &State) {
        self.home.update_config(state);
        self.config.adopt(state);
    }

    pub fn update_faxes(&self, state: &State, archive: &Archive) {
        let calls = state.data.as_ref().map(|d| &d.calls[..]);
        let unseen = calls.map_or(0, |c| c.iter().filter(|c| archive.is_new(c)).count());
        self.unseen.set_label(&unseen.to_string());
        self.unseen.set_visible(unseen > 0);
        self.faxes.update(calls, archive);
    }

    pub fn update_fax_job(&self, job: Option<&Job>) {
        self.faxes.update_job(job);
    }

    pub fn open(&self, position: u32) {
        self.sidebar.set_selected(position);
        self.split.set_show_content(true);
    }

    /// Opens the search of the current page.
    pub fn search(&self) {
        let button = match self.sidebar.selected() {
            CALLS => &self.calls.search,
            CONTACTS => &self.contacts.search,
            DEVICES => &self.devices.search,
            OVERVIEW => {
                self.open(CALLS);
                &self.calls.search
            }
            _ => return,
        };
        // Not behind what was opened from the list.
        if button.is_mapped() {
            button.set_active(true);
        }
    }

    pub fn update(&self, state: &State, lists: bool) {
        self.home.update(state, lists);
        let Some(data) = state.data.as_ref().filter(|_| lists) else {
            return;
        };
        self.calls.update(&data.calls, &state.older);
        self.messages.update(&data.machines, &data.messages);
        self.contacts
            .update(&data.books, &data.contacts, &data.blocked);
        let unheard = data.messages.iter().filter(|m| m.new).count();
        self.unheard.set_label(&unheard.to_string());
        self.unheard.set_visible(unheard > 0);
    }
}

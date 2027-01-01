//! The dialog with the keyboard shortcuts.

use crate::text::t;

pub fn dialog() -> adw::ShortcutsDialog {
    let dialog = adw::ShortcutsDialog::new();
    let general = adw::ShortcutsSection::new(Some(&t("General")));
    for (title, action) in [
        (t("Search"), "app.search"),
        (t("Refresh"), "app.refresh"),
        (t("Preferences"), "app.preferences"),
        (t("Keyboard Shortcuts"), "app.shortcuts"),
    ] {
        general.add(adw::ShortcutsItem::from_action(&title, action));
    }
    general.add(adw::ShortcutsItem::new(&t("Main Menu"), "F10"));
    general.add(adw::ShortcutsItem::new(&t("Back"), "<Alt>Left"));
    let window = adw::ShortcutsSection::new(Some(&t("Window")));
    for (title, action) in [(t("Close Window"), "window.close"), (t("Quit"), "app.quit")] {
        window.add(adw::ShortcutsItem::from_action(&title, action));
    }
    dialog.add(general);
    dialog.add(window);
    dialog
}

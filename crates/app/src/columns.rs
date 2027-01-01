//! A page of groups: one column like `AdwPreferencesPage`, two in a wide window.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::glib;

/// From this width on, there is room for two columns.
const WIDE: i32 = 860;
/// Both columns with the space between them.
const MOST: i32 = 1240;
const GAP: i32 = 32;
const SPACING: i32 = 24;
/// The same as in `AdwPreferencesPage`.
const COLUMN: i32 = 600;
const TIGHTENING: i32 = 400;

/// The width of a single column, eased like `AdwClamp` does it.
fn clamp(width: i32) -> i32 {
    if width <= TIGHTENING {
        return width;
    }
    let range = f64::from(COLUMN - TIGHTENING);
    let progress = (f64::from(width - TIGHTENING) / (3.0 * range)).min(1.0);
    TIGHTENING + (range * (1.0 - (1.0 - progress).powi(3))) as i32
}

fn height(heights: &[i32]) -> i32 {
    heights.iter().sum::<i32>() + SPACING * (heights.len().max(1) as i32 - 1)
}

/// How many groups go to the left, so that the columns end close together.
/// The order stays: down the left column, then down the right one.
fn split(heights: &[i32]) -> usize {
    (1..=heights.len())
        .min_by_key(|&at| height(&heights[..at]).max(height(&heights[at..])))
        .unwrap_or(0)
}

/// Column width, height of each group, and how many of them are on the left.
struct Plan {
    width: i32,
    heights: Vec<i32>,
    left: usize,
}

impl Plan {
    /// `second` starts the right column, if it is not to be balanced.
    fn new(groups: &[gtk::Widget], width: i32, second: Option<&gtk::Widget>) -> Self {
        let two = width >= WIDE && groups.len() > 1;
        let column = if two {
            (width.min(MOST) - GAP) / 2
        } else {
            clamp(width)
        };
        let heights: Vec<_> = groups
            .iter()
            .map(|g| g.measure(gtk::Orientation::Vertical, column).1)
            .collect();
        let fixed = || groups.iter().position(|g| Some(g) == second);
        let left = if two {
            fixed().unwrap_or_else(|| split(&heights))
        } else {
            heights.len()
        };
        Self {
            width: column,
            heights,
            left,
        }
    }

    fn height(&self) -> i32 {
        height(&self.heights[..self.left]).max(height(&self.heights[self.left..]))
    }
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Body {
        pub second: glib::WeakRef<gtk::Widget>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Body {
        const NAME: &'static str = "KlingeldrahtColumns";
        type Type = super::Body;
        type ParentType = gtk::Widget;
    }

    impl Body {
        fn groups(&self) -> Vec<gtk::Widget> {
            self.all().filter(|g| g.should_layout()).collect()
        }

        fn all(&self) -> impl Iterator<Item = gtk::Widget> + use<> {
            std::iter::successors(self.obj().first_child(), gtk::Widget::next_sibling)
        }
    }

    impl ObjectImpl for Body {
        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Body {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, size: i32) -> (i32, i32, i32, i32) {
            let groups = self.groups();
            let least = groups
                .iter()
                .map(|g| g.measure(gtk::Orientation::Horizontal, -1).0)
                .max()
                .unwrap_or(0);
            if orientation == gtk::Orientation::Horizontal {
                return (least, least.max(COLUMN), -1, -1);
            }
            let width = if size < 0 { COLUMN } else { size.max(least) };
            let height = Plan::new(&groups, width, self.second.upgrade().as_ref()).height();
            (height, height, -1, -1)
        }

        fn size_allocate(&self, width: i32, _: i32, _: i32) {
            let groups = self.groups();
            let plan = Plan::new(&groups, width, self.second.upgrade().as_ref());
            let two = plan.left < groups.len();
            let whole = if two {
                2 * plan.width + GAP
            } else {
                plan.width
            };
            let start = (width - whole) / 2;
            let flip = self.obj().direction() == gtk::TextDirection::Rtl;
            let mut y = 0;
            for (at, group) in groups.iter().enumerate() {
                if at == plan.left {
                    y = 0;
                }
                let second = two && (at >= plan.left) != flip;
                let x = start + if second { plan.width + GAP } else { 0 };
                let place = gtk::Allocation::new(x, y, plan.width, plan.heights[at]);
                group.size_allocate(&place, -1);
                y += plan.heights[at] + SPACING;
            }
        }

        /// By default, Tab would jump between the columns.
        fn focus(&self, direction: gtk::DirectionType) -> bool {
            let mut groups: Vec<_> = self.all().collect();
            match direction {
                gtk::DirectionType::TabForward => {}
                gtk::DirectionType::TabBackward => groups.reverse(),
                _ => return self.parent_focus(direction),
            }
            let inside = self.obj().focus_child();
            let from = groups.iter().position(|g| Some(g) == inside.as_ref());
            groups
                .iter()
                .skip(from.unwrap_or(0))
                .any(|g| g.is_visible() && g.child_focus(direction))
        }
    }
}

glib::wrapper! {
    pub struct Body(ObjectSubclass<imp::Body>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

pub struct Columns {
    pub view: gtk::ScrolledWindow,
    body: Body,
}

impl Columns {
    pub fn new() -> Self {
        let body: Body = glib::Object::builder()
            .property("margin-top", 24)
            .property("margin-bottom", 24)
            .property("margin-start", 12)
            .property("margin-end", 12)
            .build();
        body.add_css_class("columns");
        let view = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(
                &gtk::Viewport::builder()
                    .scroll_to_focus(true)
                    .child(&body)
                    .build(),
            )
            .build();
        Self { view, body }
    }

    pub fn add(&self, group: &adw::PreferencesGroup) {
        group.set_parent(&self.body);
    }

    /// For a page where only some titles have a button next to them.
    pub fn even(&self) {
        self.body.add_css_class("even");
    }

    /// The right column starts with this group.
    pub fn break_before(&self, group: &adw::PreferencesGroup) {
        self.body.imp().second.set(Some(group.upcast_ref()));
    }
}

/// A page whose groups come and go.
pub trait Groups {
    fn take_out(&self, group: &adw::PreferencesGroup);
}

impl Groups for Columns {
    fn take_out(&self, group: &adw::PreferencesGroup) {
        group.unparent();
    }
}

impl Groups for adw::PreferencesPage {
    fn take_out(&self, group: &adw::PreferencesGroup) {
        self.remove(group);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_end_close_together() {
        assert_eq!(split(&[300, 100, 100, 50]), 1);
        assert_eq!(split(&[100, 100, 100, 100]), 2);
        assert_eq!(split(&[50, 50, 400]), 2);
        assert_eq!(split(&[100]), 1);
        assert_eq!(split(&[]), 0);
    }

    #[test]
    fn one_column_is_like_a_preferences_page() {
        assert_eq!(clamp(336), 336);
        assert_eq!(clamp(1000), 600);
        assert_eq!(clamp(3000), 600);
        assert!((500..600).contains(&clamp(620)));
    }
}

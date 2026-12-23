//! A searchable list, used for repos, branches and commands.

use crate::ui;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone, Debug, Default)]
pub struct Item {
    pub title: String,
    pub detail: String,
    pub icon: &'static str,
    /// Small text at the end, such as a shortcut or a time.
    pub note: String,
    pub current: bool,
    /// A style class for the icon and the note, for example a failed check.
    pub tone: &'static str,
}

type Chosen = Rc<RefCell<Option<Box<dyn Fn(usize)>>>>;

#[derive(Clone)]
pub struct Picker {
    pub root: gtk::Box,
    pub search: gtk::SearchEntry,
    pub footer: gtk::Box,
    store: gio::ListStore,
    selection: gtk::SingleSelection,
    empty: adw::StatusPage,
    chosen: Chosen,
}

struct Entry {
    index: usize,
    item: Item,
    find: String,
}

impl Picker {
    pub fn new(placeholder: &str, label: &str) -> Self {
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let words: Rc<RefCell<Vec<String>>> = Rc::default();
        let w = words.clone();
        let filter = gtk::CustomFilter::new(move |o| {
            let Some(o) = o.downcast_ref::<glib::BoxedAnyObject>() else {
                return false;
            };
            let e: std::cell::Ref<Entry> = o.borrow();
            w.borrow().iter().all(|w| e.find.contains(w))
        });
        let filtered = gtk::FilterListModel::new(Some(store.clone()), Some(filter.clone()));
        let selection = gtk::SingleSelection::builder().model(&filtered).autoselect(true).build();
        let list = gtk::ListView::builder()
            .model(&selection)
            .factory(&factory())
            .single_click_activate(true)
            .css_classes(["picker"])
            .build();
        list.update_property(&[gtk::accessible::Property::Label(label)]);
        let search = gtk::SearchEntry::builder().placeholder_text(placeholder).hexpand(true).build();
        search.update_property(&[gtk::accessible::Property::Label(placeholder)]);
        let empty = adw::StatusPage::builder().title("Nothing found").css_classes(["compact"]).build();
        let scroll = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .min_content_height(120)
            .max_content_height(420)
            .build();
        let stack = gtk::Stack::new();
        stack.add_named(&scroll, Some("list"));
        stack.add_named(&empty, Some("empty"));
        stack.set_vhomogeneous(false);
        let footer = ui::column(0);
        let root = ui::column(6);
        root.append(&search);
        root.append(&stack);
        root.append(&footer);
        root.set_width_request(340);

        let show = {
            let (stack, filtered) = (stack.clone(), filtered.clone());
            move || stack.set_visible_child_name(if filtered.n_items() == 0 { "empty" } else { "list" })
        };
        filtered.connect_items_changed(move |_, _, _, _| show());
        // Not `search-changed`: it comes a moment later, so Enter right after the
        // last letter would choose from the list as it was before.
        search.connect_changed(move |s| {
            *words.borrow_mut() = s.text().to_lowercase().split_whitespace().map(str::to_owned).collect();
            filter.changed(gtk::FilterChange::Different);
        });

        let chosen: Chosen = Rc::default();
        let (c, sel, s) = (chosen.clone(), selection.clone(), search.clone());
        let choose = Rc::new(move |at: u32| {
            let Some(o) = sel.item(at).and_downcast::<glib::BoxedAnyObject>() else {
                return;
            };
            let index = o.borrow::<Entry>().index;
            if let Some(f) = c.borrow().as_ref() {
                f(index);
            }
            // The next time starts with the whole list.
            s.set_text("");
        });
        let c = choose.clone();
        list.connect_activate(move |_, at| c(at));
        let (sel, c) = (selection.clone(), choose.clone());
        search.connect_activate(move |_| c(sel.selected()));
        let keys = gtk::EventControllerKey::new();
        let (sel, l) = (selection.clone(), list.clone());
        keys.connect_key_pressed(move |k, key, _, _| {
            let last = sel.n_items().saturating_sub(1);
            let to = match key {
                gdk::Key::Down => (sel.selected() + 1).min(last),
                gdk::Key::Up => sel.selected().saturating_sub(1),
                // The search field would keep this key for itself.
                gdk::Key::Escape => {
                    let Some(e) = k.widget().and_downcast::<gtk::SearchEntry>() else {
                        return glib::Propagation::Proceed;
                    };
                    if !e.text().is_empty() {
                        e.set_text("");
                    } else if let Some(d) = e.ancestor(adw::Dialog::static_type()).and_downcast::<adw::Dialog>() {
                        d.close();
                    } else if let Some(p) = e.ancestor(gtk::Popover::static_type()).and_downcast::<gtk::Popover>() {
                        p.popdown();
                    }
                    return glib::Propagation::Stop;
                }
                _ => return glib::Propagation::Proceed,
            };
            if sel.n_items() > 0 {
                l.scroll_to(to, gtk::ListScrollFlags::SELECT, None);
            }
            glib::Propagation::Stop
        });
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        search.add_controller(keys);
        Self { root, search, footer, store, selection, empty, chosen }
    }

    pub fn set_empty(&self, title: &str, text: &str) {
        self.empty.set_title(title);
        self.empty.set_description(Some(&glib::markup_escape_text(text)));
    }

    pub fn set_items(&self, items: Vec<Item>) {
        let current = items.iter().position(|i| i.current);
        let new: Vec<_> = items
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                let find = format!("{} {}", item.title, item.detail).to_lowercase();
                glib::BoxedAnyObject::new(Entry { index, item, find })
            })
            .collect();
        self.store.splice(0, self.store.n_items(), &new);
        if self.search.text().is_empty()
            && let Some(c) = current
        {
            self.selection.set_selected(c as u32);
        }
    }

    /// Calls back with the place in the list given to `set_items`.
    pub fn connect_chosen(&self, f: impl Fn(usize) + 'static) {
        *self.chosen.borrow_mut() = Some(Box::new(f));
    }

    pub fn reset(&self) {
        self.search.set_text("");
        self.search.grab_focus();
    }
}

fn factory() -> gtk::SignalListItemFactory {
    let f = gtk::SignalListItemFactory::new();
    f.connect_setup(|_, o| {
        let Some(item) = o.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let line = ui::cell(gtk::Orientation::Horizontal, 10);
        line.append(&gtk::Image::new());
        let texts = ui::cell(gtk::Orientation::Vertical, 0);
        texts.set_hexpand(true);
        texts.set_valign(gtk::Align::Center);
        texts.append(&ui::label("", &[]));
        texts.append(&ui::label("", &["caption", "dim-label"]));
        line.append(&texts);
        line.append(&ui::label("", &["caption", "dim-label"]));
        item.set_child(Some(&line));
    });
    f.connect_bind(|_, o| {
        let Some(item) = o.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let (Some(line), Some(o)) = (item.child(), item.item().and_downcast::<glib::BoxedAnyObject>()) else {
            return;
        };
        let e: std::cell::Ref<Entry> = o.borrow();
        let image = line.first_child().and_downcast::<gtk::Image>();
        let texts = image.as_ref().and_then(|i| i.next_sibling());
        let title = texts.as_ref().and_then(|t| t.first_child()).and_downcast::<gtk::Label>();
        let detail = texts.as_ref().and_then(|t| t.last_child()).and_downcast::<gtk::Label>();
        let note = line.last_child().and_downcast::<gtk::Label>();
        if let (Some(image), Some(title), Some(detail), Some(note)) = (image, title, detail, note) {
            image.set_icon_name(Some(if e.item.current { "object-select-symbolic" } else { e.item.icon }));
            title.set_text(&e.item.title);
            title.set_css_classes(if e.item.current { &["heading"] } else { &[] });
            detail.set_text(&e.item.detail);
            detail.set_visible(!e.item.detail.is_empty());
            note.set_text(&e.item.note);
            if e.item.tone.is_empty() {
                image.set_css_classes(&[]);
                note.set_css_classes(&["caption", "dim-label"]);
            } else {
                image.set_css_classes(&[e.item.tone]);
                note.set_css_classes(&["caption", e.item.tone]);
            }
            item.set_accessible_label(&format!(
                "{} {} {} {}",
                e.item.title,
                e.item.detail,
                e.item.note,
                if e.item.current { "current" } else { "" }
            ));
        }
    });
    f
}

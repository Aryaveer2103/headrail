//! A searchable list, used for repos, branches and commands.

use crate::changes::search_field;
use crate::ui;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, Debug, Default)]
pub struct Item {
    pub title: String,
    pub detail: String,
    /// Small text at the end, such as a shortcut or a time.
    pub note: String,
    pub current: bool,
    /// A style class for the note, for example a failed check.
    pub tone: &'static str,
}

type Chosen = Rc<RefCell<Option<Box<dyn Fn(usize)>>>>;

#[derive(Clone)]
pub struct Picker {
    pub root: gtk::Box,
    pub search: gtk::SearchEntry,
    store: gio::ListStore,
    selection: gtk::SingleSelection,
    empty: gtk::Label,
    chosen: Chosen,
    /// More things to do, below the list: a label and an action.
    actions: Rc<RefCell<Vec<(String, String)>>>,
    count: Rc<Cell<usize>>,
}

struct Entry {
    index: usize,
    item: Item,
    find: String,
    /// One of the actions below the list, and whether it is the first.
    action: Option<bool>,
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
            // "New branch" is there for every name that was typed.
            (e.action.is_some() && e.item.title.starts_with("New ")) || w.borrow().iter().all(|w| e.find.contains(w))
        });
        let filtered = gtk::FilterListModel::new(Some(store.clone()), Some(filter.clone()));
        let selection = gtk::SingleSelection::builder().model(&filtered).autoselect(true).build();
        let list = gtk::ListView::builder()
            .model(&selection)
            .factory(&factory())
            .single_click_activate(true)
            .css_classes(["picker"])
            .build();
        ui::name(&list, label);
        let search = search_field(placeholder);
        let empty = ui::text("Nothing found.", &["empty"]);
        let scroll = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .min_content_height(26)
            .max_content_height(420)
            .build();
        let root = ui::column(4);
        root.append(&search);
        root.append(&empty);
        root.append(&scroll);
        root.set_width_request(360);

        // The actions do not count as something that was found.
        let show = {
            let (empty, filtered) = (empty.clone(), filtered.clone());
            move || {
                let first = filtered.item(0).and_downcast::<glib::BoxedAnyObject>();
                empty.set_visible(first.is_none_or(|o| o.borrow::<Entry>().action.is_some()));
            }
        };
        show();
        filtered.connect_items_changed(move |_, _, _, _| show());
        // Not `search-changed`: it comes a moment later, so Enter right after the
        // last letter would choose from the list as it was before.
        let (sel, l) = (selection.clone(), list.clone());
        search.connect_changed(move |s| {
            *words.borrow_mut() = s.text().to_lowercase().split_whitespace().map(str::to_owned).collect();
            filter.changed(gtk::FilterChange::Different);
            // The best match, and not the row that happens to be where the last choice was.
            if !s.text().is_empty() && sel.n_items() > 0 {
                sel.set_selected(0);
                l.scroll_to(0, gtk::ListScrollFlags::NONE, None);
            }
        });

        let chosen: Chosen = Rc::default();
        let actions: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
        let count: Rc<Cell<usize>> = Rc::default();
        let (c, sel, s) = (chosen.clone(), selection.clone(), search.clone());
        let (act, n) = (actions.clone(), count.clone());
        let choose = Rc::new(move |at: u32| {
            let Some(o) = sel.item(at).and_downcast::<glib::BoxedAnyObject>() else {
                return;
            };
            let index = o.borrow::<Entry>().index;
            if let Some(at) = index.checked_sub(n.get()) {
                let action = act.borrow().get(at).map(|a| a.1.clone());
                if let Some(p) = s.ancestor(gtk::Popover::static_type()).and_downcast::<gtk::Popover>() {
                    p.popdown();
                }
                // What was typed stays, because it can be the name of a new branch.
                let _ = s.activate_action(&action.unwrap_or_default(), None);
                return;
            }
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
        Self { root, search, store, selection, empty, chosen, actions, count }
    }

    pub fn set_empty(&self, text: &str) {
        self.empty.set_text(text);
    }

    /// More things to do below the list. They are found by typing as well.
    pub fn set_actions(&self, list: &[(&str, &str)]) {
        *self.actions.borrow_mut() = list.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect();
    }

    pub fn set_items(&self, items: Vec<Item>) {
        let current = items.iter().position(|i| i.current);
        self.count.set(items.len());
        let actions = self.actions.borrow();
        let more = actions.iter().enumerate().map(|(i, (label, _))| {
            (Item { title: label.clone(), ..Default::default() }, Some(i == 0 && !items.is_empty()))
        });
        let new: Vec<_> = items
            .iter()
            .cloned()
            .map(|i| (i, None))
            .chain(more)
            .enumerate()
            .map(|(index, (item, action))| {
                let find = format!("{} {}", item.title, item.detail).to_lowercase();
                glib::BoxedAnyObject::new(Entry { index, item, find, action })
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
        let line = ui::cell(gtk::Orientation::Horizontal, 8);
        let star = ui::label("", &["m", "acc"]);
        star.set_width_request(10);
        line.append(&star);
        let title = ui::label("", &[]);
        line.append(&title);
        let detail = ui::label("", &["faint"]);
        detail.set_hexpand(true);
        line.append(&detail);
        let note = ui::label("", &["faint", "small"]);
        note.set_ellipsize(gtk::pango::EllipsizeMode::None);
        line.append(&note);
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
        let star = line.first_child().and_downcast::<gtk::Label>();
        let title = star.as_ref().and_then(|t| t.next_sibling()).and_downcast::<gtk::Label>();
        let detail = title.as_ref().and_then(|t| t.next_sibling()).and_downcast::<gtk::Label>();
        let note = line.last_child().and_downcast::<gtk::Label>();
        if let (Some(star), Some(title), Some(detail), Some(note)) = (star, title, detail, note) {
            star.set_text(if e.item.current { "*" } else { "" });
            title.set_text(&e.item.title);
            // Where there is little room, the text beside it gives way first.
            title.set_width_chars(e.item.title.chars().count().min(26) as i32);
            detail.set_text(&e.item.detail);
            note.set_text(&e.item.note);
            note.set_css_classes(&[if e.item.tone.is_empty() { "faint" } else { e.item.tone }, "small"]);
            if e.action == Some(true) {
                line.add_css_class("first-action");
            } else {
                line.remove_css_class("first-action");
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

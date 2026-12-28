//! Start a blank profile or duplicate a saved one using the editor's copy
//! policy. The search field stays focused while the active option moves in the
//! list.

use std::cell::Cell;

use super::*;

#[derive(Clone, Copy)]
enum Source {
	Blank(Kind),
	Saved(usize),
}

impl Source {
	fn draft(self, entries: &[Connection], group: &str) -> Screen {
		match self {
			Self::Blank(kind) => {
				let mut target = Target::blank(kind);
				group.clone_into(&mut target.value.group);
				Draft::open(target, None)
			},
			Self::Saved(i) => {
				let mut value = entries[i].clone();
				if !group.is_empty() {
					group.clone_into(&mut value.group);
				}
				Draft::existing(value, true, entries)
			},
		}
	}
}

fn matches(query: &str, title: &str, detail: &str) -> bool {
	if query.is_empty() {
		return true;
	}
	let key = stencil_i18n::search_key(&format!("{title} {detail}"));
	query.split_whitespace().all(|word| key.contains(word))
}

// Only index the visible fields, never a private key path or login script.
fn saved_row(entry: &Connection, query: &str) -> Option<(String, String)> {
	let title = format!("{} · {}", entry.name, entry.group);
	let summary = entry.summary();
	if !matches(query, &title, &summary) {
		return None;
	}
	let detail = if matches!(entry.kind, Kind::Ssh | Kind::Sftp)
		&& let Some((protocol, address)) = summary.split_once(" · ")
	{
		format!("{protocol} · {}", target_first(entry, address))
	} else {
		summary
	};
	Some((title, detail))
}

struct Picker {
	dialog:  DialogHandle,
	prefs:   Prefs,
	group:   String,
	entries: Vec<Connection>,
	input:   NodeId,
	list:    NodeId,
	rows:    Vec<(NodeId, Source)>,
	active:  usize,
}

impl Picker {
	fn refresh(&mut self, doc: &mut Document) {
		let query = stencil_i18n::search_key(doc.input_value(self.input).trim());
		doc.remove_attr(self.input, "aria-activedescendant");
		self.rows.clear();
		for child in doc.children(self.list).to_vec() {
			doc.remove(child);
		}
		for (kind, class, label, keywords) in [
			(Kind::Ssh, "tn-mint-template-ssh", tr!("mint_templates.ssh"), "ssh shell"),
			(Kind::Sftp, "tn-mint-template-sftp", tr!("mint_templates.sftp"), "sftp files"),
			(Kind::Serial, "tn-mint-template-serial", tr!("mint_templates.serial"), "serial com uart"),
			(Kind::Tcp, "tn-mint-template-tcp", tr!("mint_templates.tcp"), "tcp socket"),
			(Kind::Rdp, "tn-mint-template-rdp", tr!("mint_templates.rdp"), "rdp remote desktop"),
			(Kind::Web, "tn-mint-template-web", tr!("mint_templates.web"), "web http https"),
			(Kind::Sqlite, "tn-mint-template-sqlite", tr!("mint_templates.sqlite"), "sqlite database"),
			(
				Kind::Shell,
				"tn-mint-template-shell",
				tr!("mint_local.shell"),
				"local powershell pwsh cmd",
			),
			(Kind::Wsl, "tn-mint-template-wsl", tr!("mint_local.wsl"), "linux distribution"),
			(Kind::Cli, "tn-mint-template-cli", tr!("mint_local.cli"), "local program exe argv"),
		] {
			if !matches(&query, &label, keywords) {
				continue;
			}
			if self.rows.is_empty() {
				caption(doc, self.list, "tn-mint-template-heading", &tr!("mint_templates.builtin"));
			}
			self.row(doc, Source::Blank(kind), kind, class, &label, "");
		}
		let builtins = self.rows.len();
		for i in 0..self.entries.len() {
			let entry = &self.entries[i];
			let Some((title, detail)) = saved_row(entry, &query) else {
				continue;
			};
			if self.rows.len() == builtins {
				caption(doc, self.list, "tn-mint-template-heading", &tr!("mint_templates.copies"));
			}
			self.row(doc, Source::Saved(i), entry.kind, "tn-mint-template-copy", &title, &detail);
		}
		doc.scroll_to(self.list, 0.0, 0.0, ScrollBehavior::Instant);
		if self.rows.is_empty() {
			caption(doc, self.list, "tn-mint-template-empty", &tr!("mint_templates.empty"));
		} else {
			self.active = 0;
			self.mark(doc, true);
		}
	}

	fn row(
		&mut self,
		doc: &mut Document,
		source: Source,
		kind: Kind,
		class: &str,
		label: &str,
		detail: &str,
	) {
		let node = doc.create(Tag::Button);
		let list = self.list;
		let index = self.rows.len();
		doc.add_class(node, "tn-mint-template-row");
		doc.add_class(node, class);
		doc.set_attr(node, "role", "option");
		doc.set_attr(node, "tabindex", "-1");
		doc.set_attr(node, "aria-selected", "false");
		doc.set_attr(node, "id", format!("mint-option-{list:?}-{index}"));
		doc.append(list, node);
		stencil_kit::decorative_icon(doc, glyph(kind), node);
		let text = if matches!(source, Source::Saved(_)) {
			doc.set_attr(node, "title", format!("{label}\n{detail}"));
			let lines = part(doc, node, "tn-mint-template-lines");
			if matches!(kind, Kind::Ssh | Kind::Sftp) {
				doc.add_class(lines, "tn-mint-template-network");
			}
			lines
		} else {
			node
		};
		caption(doc, text, "tn-mint-template-title", label);
		caption(doc, text, "tn-mint-template-detail", detail);
		doc.on_event(node, EventKind::Click, move |doc, ev| {
			ev.stop();
			doc.with_node_state::<Self, _>(list, |doc, picker| picker.choose(doc, source));
		});
		self.rows.push((node, source));
	}

	fn mark(&self, doc: &mut Document, selected: bool) {
		let node = self.rows[self.active].0;
		doc.toggle_class(node, "on", selected);
		doc.set_attr(node, "aria-selected", selected.to_string());
		if selected {
			doc.set_attr(
				self.input,
				"aria-activedescendant",
				format!("mint-option-{:?}-{}", self.list, self.active),
			);
		}
	}

	fn key(&mut self, doc: &mut Document, key: Key) {
		let n = self.rows.len();
		if n == 0 {
			return;
		}
		if key == Key::Enter {
			self.choose(doc, self.rows[self.active].1);
			return;
		}
		self.mark(doc, false);
		self.active = if key == Key::Down {
			(self.active + 1) % n
		} else {
			(self.active + n - 1) % n
		};
		self.mark(doc, true);
		doc.scroll_into_view_within(self.rows[self.active].0, self.list, ScrollBlock::Nearest);
	}

	fn choose(&self, doc: &mut Document, source: Source) {
		if !self.dialog.is_open(doc)
			|| with_model(doc, self.prefs, |m| m.mint.dialog != Some(self.dialog))
		{
			return;
		}
		let draft = source.draft(&self.entries, &self.group);
		// Retire the picker's Escape handler before installing the editor's.
		// close() bypasses on_close, which is reserved for user dismissal.
		self.dialog.close(doc);
		show(doc, self.prefs, draft);
	}
}

pub(super) fn open(doc: &mut Document, prefs: Prefs, group: String) {
	let owner = Rc::new(Cell::new(None));
	let closing = owner.clone();
	let dialog = Dialog::new(tr!("mint_templates.title"))
		.no_cancel()
		.dismiss_on_backdrop()
		.on_close(move |doc| {
			with_model(doc, prefs, |model| {
				if model.mint.dialog == closing.get() {
					model.mint.dialog = None;
				}
			});
		})
		.open(doc, prefs.root());
	owner.set(Some(dialog));
	with_model(doc, prefs, |model| model.mint.dialog = Some(dialog));
	const SHEET: stencil_ui::Sheet = stencil_ui::sheet!("../../../../styles/mint-templates.css");
	doc.add_class(dialog.layer, "tn-mint-templates");
	doc.attach_component_sheets(dialog.layer, stencil_kit::DIALOG_HOST, &[SHEET]);
	let mut entries = mint_store::load().unwrap_or_else(|error| {
		dialog.set_error(doc, Some(&error));
		Vec::new()
	});
	entries.sort_by_cached_key(|e| {
		(stencil_i18n::search_key(&e.group), stencil_i18n::search_key(&e.name))
	});
	dialog.set_body(doc, |doc, body| {
		let bar = part(doc, body, "tn-mint-template-bar");
		stencil_kit::decorative_icon(doc, Icon::Search, bar);
		let placeholder = tr!("mint_templates.search");
		let input = text_input(doc, bar, "tn-mint-template-search", &placeholder, "");
		doc.set_attr(input, "placeholder", placeholder.into_owned());
		let list = part(doc, body, "tn-mint-template-list");
		// Keep the search field still as rows disappear. Flex can shrink this
		// viewport on a short screen and the results scroll inside it.
		let copies = entries.len().min(6);
		let height = if copies == 0 {
			276.0
		} else {
			316.0 + 34.0 * copies as f32
		};
		doc.style(list).set(P::Height, height);
		let id = format!("mint-templates-{list:?}");
		doc.set_attr(list, "id", id.clone());
		doc.set_attr(list, "role", "listbox");
		doc.set_attr(list, "aria-label", tr!("mint_templates.title").into_owned());
		doc.set_attr(input, "role", "combobox");
		doc.set_attr(input, "aria-expanded", "true");
		doc.set_attr(input, "aria-autocomplete", "list");
		doc.set_attr(input, "aria-controls", id);
		let mut picker =
			Picker { dialog, prefs, group, entries, input, list, rows: Vec::new(), active: 0 };
		picker.refresh(doc);
		doc.set_state(list, picker);
		doc.on_event(input, EventKind::Input, move |doc, _| {
			doc.with_node_state::<Picker, _>(list, |doc, picker| picker.refresh(doc));
		});
		doc.on_event(input, EventKind::KeyDown, move |doc, ev| {
			if let Some(key @ (Key::Up | Key::Down | Key::Enter)) = ev.key
				&& ev.mods == Default::default()
			{
				ev.stop();
				ev.prevent();
				doc.with_node_state::<Picker, _>(list, |doc, picker| picker.key(doc, key));
			}
		});
	});
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn copying_to_a_group_preserves_the_source_and_drops_automatic_actions() {
		let entries = [Connection {
			id: "source".into(),
			group: "Lab".into(),
			name: "Board".into(),
			fingerprint: "pin".into(),
			port: 22,
			login: vec![LoginStep { send: "pwd".into(), ..Default::default() }],
			forwards: vec![Forward::default()],
			..Connection::default()
		}];
		for (destination, expected) in [("", "Lab"), ("New/Rack", "New/Rack")] {
			let Screen::Edit(copy) = Source::Saved(0).draft(&entries, destination) else {
				unreachable!()
			};
			let value = copy.current.edited().unwrap();
			assert!(copy.previous.is_none());
			assert_eq!(value.group, expected);
			assert!(value.id.is_empty() && value.name.is_empty() && value.fingerprint.is_empty());
			assert!(value.forwards.is_empty() && value.login.is_empty());
		}
		assert_eq!(entries[0].group, "Lab");
		assert_eq!(entries[0].login.len(), 1);
		let Screen::Edit(blank) = Source::Blank(Kind::Serial).draft(&entries, "Rack") else {
			unreachable!()
		};
		assert_eq!(blank.current.value.kind, Kind::Serial);
		assert_eq!(blank.current.value.group, "Rack");
	}

	#[test]
	fn same_name_copies_lead_with_host_and_still_match_user_at_host() {
		let mut entry = Connection {
			group: "Lab/Power".into(),
			name: "Bench".into(),
			host: "device1.example.invalid".into(),
			user: "operator".into(),
			port: 22,
			..Default::default()
		};
		let (title, detail) = saved_row(&entry, "operator@device1").unwrap();
		assert!(title.starts_with("Bench"));
		assert_eq!(detail, "SSH · device1.example.invalid:22 · operator");
		entry.host = "device2.example.invalid".into();
		assert!(saved_row(&entry, "operator@device1").is_none());
		let (_, detail) = saved_row(&entry, "").unwrap();
		assert!(detail.starts_with("SSH · device2"));
	}

	#[test]
	fn copy_target_keeps_ipv6_and_account_boundaries() {
		let mut entry = Connection {
			kind: Kind::Sftp,
			user: "operator@team".into(),
			host: "2001:db8::1".into(),
			port: 2222,
			..Default::default()
		};
		let (_, detail) = saved_row(&entry, "operator@team").unwrap();
		assert_eq!(detail, "SFTP · [2001:db8::1]:2222 · operator@team");
		entry.kind = Kind::Tcp;
		assert_eq!(saved_row(&entry, "").unwrap().1, entry.summary());
	}

	#[test]
	fn saved_search_matches_visible_words_only() {
		let entry = Connection {
			name: "Build".into(),
			group: "Lab/Servers".into(),
			host: "example.org".into(),
			identity: "private-path".into(),
			fingerprint: "private-pin".into(),
			login: vec![LoginStep { send: "private-command".into(), ..Default::default() }],
			..Connection::default()
		};
		assert!(saved_row(&entry, "lab ssh build example").is_some());
		assert!(saved_row(&entry, "private").is_none());
	}
}

//! Windows Mint text snippets. Nothing stored here is evaluated on load.
//! Each confirmation is bound to one foreground local PTY and its prompt.
mod batch;
mod binding;
mod dispatch;
mod handoff;
mod history;
pub(super) mod quick_input;
pub(super) use history::tool_history;
mod quick_edit;
pub(super) use quick_edit::swatches;
mod receipts;
mod repeat;
mod suggest;
pub(super) use suggest::ReplySource;

pub(super) const SHEET: stencil_ui::Sheet = stencil_ui::sheet!("../../styles/mint-snippets.css");

use std::path::{Path, PathBuf};

use stencil_i18n::tr;
use stencil_kit::{Dialog, DialogHandle};
use stencil_ui::{Document, EventKind, NodeId, Tag};
use stencil_window::system::{DialogResult, OpenDialog, Pick};

use super::{Tern, defer, mint_blocks, reactive};
use crate::mint_store::snippets::{self, Entry, Library};

type Result<T = ()> = std::result::Result<T, String>;

/// The dock consumes this only after the editor has closed. Cancellation
/// and deletion do not override its active scene.
pub(super) type SavedScene = std::rc::Rc<std::cell::Cell<Option<String>>>;

/// A short-lived label for this window layout. Never use a number to
/// address a terminal, persist a selection, or deduplicate an Agent reply.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Position {
	tab:   usize,
	block: usize,
}

impl Position {
	fn at(s: &crate::session::Session, id: u64) -> Option<Self> {
		let index = s.tab_of(id)?;
		let tab = s.numbered_tabs().iter().position(|&i| i == index)? + 1;
		// Count every block, including non-terminal siblings.
		let block = s.tabs[index].blocks().iter().position(|&pane| pane == id)? + 1;
		Some(Self { tab, block })
	}

	fn label(self) -> String {
		format!("{} {} · {} {}", tr!("snip_loc.tab"), self.tab, tr!("snip_loc.block"), self.block)
	}

	fn short(self) -> String {
		format!("{}·{}", self.tab, self.block)
	}

	fn mark(self, doc: &mut Document, node: NodeId) {
		doc.set_attr(node, "data-position", format!("{}:{}", self.tab, self.block));
	}
}

fn target_number(order: usize) -> String {
	format!("{} {order}", tr!("run_inspect.target"))
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct Target {
	space:      u64,
	session:    String,
	pane:       u64,
	position:   Position,
	pid:        u32,
	instance:   u64,
	channel:    Option<String>,
	generation: u64,
	title:      String,
	cwd:        String,
	cursor:     (i64, u16),
	stamp:      u64,
}

use crate::session::mint_keep::reserved as holding;

fn sensitive(line: &str) -> bool {
	let s = line.to_lowercase();
	[
		"password",
		"passphrase",
		"passcode",
		"verification code",
		"one-time code",
		"otp:",
		"pin:",
		"密码",
		"口令",
		"验证码",
		"密碼",
		"驗證碼",
	]
	.iter()
	.any(|w| s.contains(w))
}

impl Target {
	fn capture(app: &Tern) -> Option<Self> {
		Self::at(app, app.session.focus_id()?)
	}

	fn at(app: &Tern, id: u64) -> Option<Self> {
		Self::read(app, id, Position::at(&app.session, id)?)
	}

	fn read(app: &Tern, id: u64, position: Position) -> Option<Self> {
		if app.session.pane_space(id) != Some(app.session.space)
			|| holding(&app.session.current_space().name)
			|| crate::session::hosts::host_of(id) != crate::session::hosts::LOCAL
		{
			return None;
		}
		let p = app.session.pane(id)?;
		let t = p.term.as_ref()?;
		let screen = t.screen();
		if !app.session.window_focused
			|| !app.ui.window_focused()
			|| app.ui.password_focused()
			|| app.session.is_locked(app.session.space)
			|| !super::mint_channels::input_ready(app, id)
			|| p.mint_tool.is_some()
			|| p.mint_reports.is_some()
			|| app.session.broadcasting()
			|| p.shows_chat()
			|| p.waking
			|| p.error.is_some()
			|| p.tmux.is_some()
			|| !crate::daemon::wire::Broadcast::ready(t)
		{
			return None;
		}
		let cursor = screen.cursor_cell_range();
		let line = screen
			.runs_at_range(cursor.0)
			.into_iter()
			.map(|run| run.text)
			.collect::<String>();
		if sensitive(&line) || !snippets::safe(&p.dir.path.to_string_lossy()) {
			return None;
		}
		Some(Self {
			space: app.session.space,
			session: app.session.current_space().name.clone(),
			pane: p.id,
			position,
			pid: app.session.local_child_pid(p)?,
			instance: p.snippet_instance()?,
			channel: p.mint_channel.as_ref().map(|c| c.id.clone()),
			generation: p.commands.generation,
			title: p
				.title()
				.filter(|s| snippets::safe(s))
				.unwrap_or_default()
				.chars()
				.take(128)
				.collect(),
			cwd: p.dir.path.display().to_string(),
			cursor,
			stamp: screen.row_stamp_at_range(cursor.0),
		})
	}

	fn summary(&self) -> String {
		let mut label = format!("{} · PID {}", self.position.label(), self.pid);
		if !self.title.is_empty() {
			label.push_str(" · ");
			label.push_str(&self.title);
		}
		label
	}

	fn label(&self) -> String {
		let path = if snippets::safe(&self.session) {
			format!("{} · {}", self.session, self.cwd)
		} else {
			self.cwd.clone()
		};
		format!("{}\n{path}", self.summary())
	}
}

/// Throw away the confirmation itself when leaving the terminal or window.
/// The final write also checks the prompt, process and document synchronously.
struct Approval;

struct VisibleApproval {
	owner:  NodeId,
	dialog: DialogHandle,
}

pub(super) fn focus_epoch(doc: &Document) -> u64 {
	binding::epoch(doc)
}

// Losing focus does not cause a render. Revoke even if the original window
// becomes active again before any new frame is presented.
pub(super) fn window_blurred(app: &mut Tern) {
	let doc = &mut app.ui;
	binding::invalidate(doc);
	if let Some(VisibleApproval { owner, dialog }) = doc.take_state::<VisibleApproval>(doc.root())
		&& doc.contains(owner)
		&& dialog.is_open(doc)
	{
		batch::revoke(doc, owner);
		dialog.set_error(doc, Some(&tr!("snips.blocked")));
	}
}
impl reactive::Reaction for Approval {
	type Props = (DialogHandle, u64);

	const PHASE: reactive::Phase = reactive::Phase::Dialogs;

	fn react(app: &mut Tern, owner: NodeId, (dialog, pane): &Self::Props, _: reactive::Change) {
		if app.ui.contains(owner)
			&& dialog.is_open(&app.ui)
			&& (!app.session.window_focused
				|| app.session.focus_id() != Some(*pane)
				|| app.session.broadcasting()
				|| app
					.session
					.pane(*pane)
					.is_none_or(|p| p.exited.is_some() || p.hibernated))
		{
			batch::revoke(&mut app.ui, owner);
			dialog.set_error(&mut app.ui, Some(&tr!("snips.blocked")));
		}
	}
}

struct Panel {
	dialog:      DialogHandle,
	library:     Library,
	directory:   String,
	binding:     binding::Binding,
	selected:    Option<usize>,
	entry:       Entry,
	query:       String,
	editor:      Option<std::rc::Rc<quick_edit::Editor>>,
	quick_scene: Option<SavedScene>,
}

fn part(doc: &mut Document, parent: NodeId, class: &str) -> NodeId {
	let id = doc.create(Tag::Div);
	doc.add_class(id, class);
	doc.append(parent, id);
	id
}

fn text(doc: &mut Document, parent: NodeId, class: &str, value: &str) {
	let id = part(doc, parent, class);
	doc.append_text(id, value);
}

fn field(doc: &mut Document, parent: NodeId, class: &str, hint: &str, value: &str) -> NodeId {
	let id = doc.create(Tag::Input);
	doc.add_class(id, class);
	doc.add_class(id, "pf-in");
	doc.set_attr(id, "aria-label", hint.to_owned());
	doc.set_attr(id, "placeholder", hint.to_owned());
	doc.set_attr(id, "autocomplete", "off");
	doc.set_attr(id, "spellcheck", "false");
	doc.append(parent, id);
	doc.set_input_value(id, value);
	id
}

fn button(
	doc: &mut Document,
	parent: NodeId,
	body: NodeId,
	class: &str,
	label: &str,
	action: impl Fn(&mut Document, &mut Panel) -> Result + 'static,
) -> NodeId {
	let id = doc.create(Tag::Button);
	for c in [
		"btn",
		"sm",
		class,
		if matches!(
			class,
			"ms-send"
				| "ms-save"
				| "ms-preview"
				| "ms-add"
				| "ms-retry"
				| "ms-confirm"
				| "ms-reselect"
				| "ms-check"
				| "ms-review-steps"
		) {
			"accent"
		} else {
			"ghost"
		},
	] {
		doc.add_class(id, c);
	}
	// The button is a flex container. Give its variable-length label
	// a text box of its own so the last glyph is ellipsized, not cut.
	if matches!(class, "ms-item" | "ms-target" | "ms-pin-target") {
		text(doc, id, "ms-item-label", label);
	} else {
		doc.append_text(id, label);
	}
	doc.append(parent, id);
	doc.on_event(id, EventKind::Click, move |doc, ev| {
		ev.stop();
		doc.with_node_state::<Panel, _>(body, |doc, state| {
			if state.dialog.is_open(doc) {
				state.dialog.set_error(doc, None);
				if let Err(e) = action(doc, state) {
					state.dialog.set_error(doc, Some(&e));
				}
			}
		});
	});
	id
}

fn browse(doc: &mut Document, row: NodeId, body: NodeId, input: NodeId, directory: bool) {
	button(doc, row, body, "ms-browse", &tr!("mint_settings.browse"), move |doc, p| {
		pick_path(doc, p.dialog, input, directory);
		Ok(())
	});
}

fn pick_path(doc: &mut Document, dialog: DialogHandle, input: NodeId, directory: bool) {
	defer(doc, move |app| {
		if !dialog.is_open(&app.ui) || !app.ui.contains(input) {
			return;
		}
		let request = OpenDialog {
			pick: if directory {
				Pick::Directories
			} else {
				Pick::Files
			},
			..Default::default()
		};
		app.system
			.open_dialog_then(request, move |app: &mut Tern, result| {
				if let DialogResult::Open { files, .. } = result
					&& let Some(path) = files.first().and_then(|p| p.to_str())
					&& dialog.is_open(&app.ui)
					&& app.ui.contains(input)
				{
					app.ui.set_input_value(input, path);
					app.render();
				}
			});
	});
}

fn argument_field(
	doc: &mut Document,
	dialog: DialogHandle,
	body: NodeId,
	key: &str,
	prior: &str,
) -> NodeId {
	// Older snippets use {{file}} as a plain variable. Offer a picker
	// without forcing such values to be existing local paths.
	if key != "file" && !key.starts_with("file:") {
		return field(doc, body, "ms-param", key, prior);
	}
	let row = part(doc, body, "ms-row");
	let input = field(doc, row, "ms-param", &tr!("workbench.file_value"), prior);
	doc.set_attr(input, "aria-label", key.to_owned());
	let pick = doc.create(Tag::Button);
	doc.add_classes(pick, "btn sm ghost ms-browse");
	doc.append_text(pick, &tr!("mint_settings.browse"));
	doc.append(row, pick);
	doc.on_event(pick, EventKind::Click, move |doc, ev| {
		ev.stop();
		pick_path(doc, dialog, input, false);
	});
	input
}

impl Panel {
	fn scope(&self) -> String {
		if self.library.root.is_empty() {
			tr!("snips.global").into_owned()
		} else {
			self.library.root.clone()
		}
	}

	fn list(&mut self, doc: &mut Document) {
		if self.quick_scene.is_some() {
			self.dialog.close(doc);
			return;
		}
		self.editor = None;
		self.binding.switch(&self.library.root);
		self.dialog.set_body(doc, |doc, body| {
			let row = part(doc, body, "ms-row");
			let global = button(doc, row, body, "ms-global", &tr!("snips.global"), |doc, p| {
				p.library = Library::open(String::new())?;
				p.query.clear();
				p.list(doc);
				Ok(())
			});
			let project = button(doc, row, body, "ms-project", &tr!("snips.project"), |doc, p| {
				p.directory(doc, false);
				Ok(())
			});
			doc.set_attr(
				if self.library.root.is_empty() {
					global
				} else {
					project
				},
				"aria-pressed",
				"true",
			);
			button(doc, row, body, "ms-import", &tr!("snips.import"), |doc, p| {
				p.directory(doc, true);
				Ok(())
			});
			history::button_in(doc, row, body);
			let targets = part(doc, body, "ms-row");
			binding::control(doc, targets, self);
			suggest::control(doc, targets, self);
			if !self.library.root.is_empty() {
				text(doc, body, "ms-meta", &self.scope());
			}
			let bar = part(doc, body, "ms-row");
			let search = field(doc, bar, "ms-search", &tr!("snips.search"), &self.query);
			button(doc, bar, body, "ms-new", &tr!("snips.new"), |doc, p| {
				p.selected = None;
				p.entry = Entry::default();
				p.edit(doc);
				Ok(())
			});
			let results = part(doc, body, "ms-results");
			doc.on_event(search, EventKind::Input, move |doc, _| {
				doc.with_node_state::<Panel, _>(body, |doc, p| {
					p.query = doc.input_value(search).to_owned();
					p.results(doc, results);
				});
			});
			self.results(doc, results);
		});
	}

	fn results(&self, doc: &mut Document, results: NodeId) {
		for child in doc.children(results).to_vec() {
			doc.remove(child);
		}
		let query = self.query.trim().to_lowercase();
		let mut hits = self
			.library
			.rows
			.iter()
			.enumerate()
			.filter(|(_, e)| {
				[&e.name, &e.group, &e.text, &e.origin]
					.iter()
					.any(|s| s.to_lowercase().contains(&query))
			})
			.collect::<Vec<_>>();
		hits.sort_by_cached_key(|(_, e)| (e.group.to_lowercase(), e.name.to_lowercase()));
		if hits.is_empty() {
			text(doc, results, "ms-meta", &tr!("snips.empty"));
		}
		let general = tr!("snips.general");
		// A name search may hide a draft while leaving its scene visible.
		let drafts = self
			.library
			.rows
			.iter()
			.enumerate()
			.filter(|(_, e)| e.name.is_empty())
			.map(|(i, e)| (e.group.to_lowercase(), i))
			.collect::<std::collections::BTreeMap<_, _>>();
		let mut group = None;
		for (i, e) in hits {
			let key = e.group.to_lowercase();
			if group.as_ref() != Some(&key) {
				let draft = drafts.get(&key).copied();
				group = Some(key);
				let header = part(doc, results, "ms-row");
				doc.add_class(header, "ms-scene");
				let label = if e.group.is_empty() {
					general.as_ref()
				} else {
					&e.group
				};
				let title = part(doc, header, "ms-title");
				doc.append_text(title, label);
				doc.set_attr(title, "title", label.to_owned());
				let scene = e.group.clone();
				let (class, action) = if draft.is_some() {
					("ms-resume", tr!("snips.resume"))
				} else {
					("ms-compose", tr!("snips.compose"))
				};
				button(doc, header, self.dialog.body, class, &action, move |doc, p| {
					p.selected = draft;
					p.entry = match draft {
						Some(at) => p.library.rows[at].clone(),
						None => Entry { group: scene.clone(), ..Entry::default() },
					};
					p.compose(doc);
					Ok(())
				});
			}
			if e.name.is_empty() {
				continue;
			}
			let row = part(doc, results, "ms-row");
			doc.add_class(row, "ms-command");
			let item = button(doc, row, self.dialog.body, "ms-item", &e.name, move |doc, p| {
				p.entry = p.library.rows[i].clone();
				p.selected = Some(i);
				p.edit(doc);
				Ok(())
			});
			doc.set_attr(item, "title", e.name.clone());
			if !e.reference {
				button(doc, row, self.dialog.body, "ms-quick", &tr!("snips.preview"), move |doc, p| {
					p.entry = p.library.rows[i].clone();
					p.selected = Some(i);
					// A rejected template must not leave another scene's
					// draft input attached to this selection.
					if let Err(error) = p.preview(doc) {
						p.edit(doc);
						return Err(error);
					}
					Ok(())
				});
			}
		}
	}

	/// Show only a deliberately opened draft. Its input stays in this
	/// document until the user asks to save, edit or review it.
	fn compose(&self, doc: &mut Document) {
		let body = self.dialog.body;
		for child in doc.children(body).to_vec() {
			if doc.has_class(child, "ms-pad") {
				doc.remove(child);
			}
		}
		let pad = part(doc, body, "ms-pad");
		let row = part(doc, pad, "ms-row");
		doc.add_class(row, "ms-scene");
		let label = format!("{} · {}", tr!("snips.draft"), self.scene());
		let title = part(doc, row, "ms-title");
		doc.append_text(title, &label);
		doc.set_attr(title, "title", label);
		button(doc, row, body, "ms-dismiss", &tr!("snips.close_draft"), move |doc, _| {
			doc.remove(pad);
			Ok(())
		});
		let input = field(doc, pad, "ms-input", &tr!("snips.text"), &self.entry.text);
		text(doc, pad, "ms-meta", &tr!("snips.manual"));
		let bar = part(doc, pad, "ms-row");
		button(doc, bar, body, "ms-details", &tr!("snips.details"), move |doc, p| {
			p.entry.text = doc.input_value(input).to_owned();
			p.edit(doc);
			Ok(())
		});
		button(doc, bar, body, "ms-draft", &tr!("snips.save_draft"), move |doc, p| {
			p.entry.text = doc.input_value(input).to_owned();
			p.save_draft(doc)
		});
		button(doc, bar, body, "ms-preview", &tr!("snips.preview"), move |doc, p| {
			p.entry.text = doc.input_value(input).to_owned();
			p.preview(doc)
		});
		doc.focus(input);
	}

	fn scene(&self) -> String {
		if self.entry.group.is_empty() {
			tr!("snips.general").into_owned()
		} else {
			self.entry.group.clone()
		}
	}

	fn back(&self, doc: &mut Document, row: NodeId) {
		button(doc, row, self.dialog.body, "ms-back", &tr!("snips.library"), |doc, p| {
			p.list(doc);
			Ok(())
		});
	}

	fn directory(&self, doc: &mut Document, import: bool) {
		self.dialog.set_body(doc, |doc, body| {
			let row = part(doc, body, "ms-row");
			self.back(doc, row);
			text(doc, body, "ms-title", &self.scope());
			let hint = if import {
				tr!("snips.legacy")
			} else {
				tr!("snips.bind")
			};
			text(doc, body, "ms-meta", &hint);
			let path = field(doc, body, "ms-path", &hint, if import { "" } else { &self.directory });
			let row = part(doc, body, "ms-row");
			browse(doc, row, body, path, !import);
			button(doc, row, body, "ms-open", &tr!("snips.open"), move |doc, p| {
				let raw = PathBuf::from(doc.input_value(path));
				if !import {
					let root = snippets::project(&raw)?;
					p.library = Library::open(root.clone())?;
					p.directory = root;
					p.query.clear();
					p.list(doc);
					return Ok(());
				}
				p.read_catalog(doc, path, raw)?;
				Ok(())
			});
		});
	}

	// Resolving legacy session names may touch multiple JSON files. Keep
	// discovery off the UI thread and bind late replies to this chooser.
	fn read_catalog(&self, doc: &mut Document, field: NodeId, path: PathBuf) -> Result {
		let dialog = self.dialog;
		let root = self.library.root.clone();
		let (tx, rx) = flume::bounded(1);
		let wake = doc.receive(field, rx, move |doc, result: Result<Vec<snippets::Candidate>>| {
			doc.remove_attr(dialog.body, "inert");
			if !dialog.is_open(doc) {
				return;
			}
			match result {
				Err(e) => dialog.set_error(doc, Some(&e)),
				Ok(rows) => {
					doc.with_node_state::<Panel, _>(dialog.body, |doc, p| p.import_rows(doc, rows));
				},
			}
		});
		stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
			if tx.send(snippets::legacy(&path, &root)).is_ok() {
				wake.wake();
			}
		})
		.map_err(|e| e.to_string())?;
		doc.set_attr(dialog.body, "inert", true);
		Ok(())
	}

	fn import_rows(&self, doc: &mut Document, rows: Vec<snippets::Candidate>) {
		self.dialog.set_body(doc, |doc, body| {
			let row = part(doc, body, "ms-row");
			self.back(doc, row);
			text(doc, body, "ms-title", &self.scope());
			text(doc, body, "ms-meta", &tr!("snips.pick"));
			for candidate in rows {
				let e = candidate.entry;
				text(doc, body, "ms-title", &e.name);
				text(doc, body, "ms-meta", &e.origin);
				text(doc, body, "ms-code", &e.text);
				let row = part(doc, body, "ms-row");
				text(doc, row, "ms-meta", &candidate.detail);
				if candidate.allowed {
					button(doc, row, body, "ms-add", &tr!("snips.add"), move |doc, p| {
						p.library.update(None, Some(e.clone()))?;
						p.query.clear();
						p.list(doc);
						Ok(())
					});
				}
			}
		});
	}

	fn edit(&mut self, doc: &mut Document) {
		let editor = self
			.editor
			.get_or_insert_with(|| quick_edit::Editor::open(&self.library, &self.entry))
			.clone();
		self.dialog.set_body(doc, |doc, body| {
			let form = part(doc, body, "ms-review-list");
			doc.add_class(form, "ms-editor");
			let actions = part(doc, body, "ms-row");
			doc.add_class(actions, "ms-review-actions");
			let top = if self.quick_scene.is_some() {
				actions
			} else {
				let row = part(doc, form, "ms-row");
				self.back(doc, row);
				binding::control(doc, row, self);
				row
			};
			if let Some(i) = self.selected {
				let removal = editor.clone();
				button(doc, top, body, "ms-delete", &tr!("snips.delete"), move |doc, p| {
					let removal = removal.clone();
					p.dialog.set_body(doc, |doc, body| {
						text(doc, body, "ms-title", &p.scope());
						text(doc, body, "ms-meta", &p.entry.name);
						text(doc, body, "ms-code", &p.entry.text);
						let row = part(doc, body, "ms-row");
						button(doc, row, body, "ms-edit", &tr!("snips.back"), |doc, p| {
							p.edit(doc);
							Ok(())
						});
						button(doc, row, body, "ms-remove", &tr!("snips.remove"), move |doc, p| {
							removal.save(&mut p.library, Some(i), None)?;
							p.list(doc);
							Ok(())
						});
					});
					Ok(())
				});
			}
			if self.quick_scene.is_none() && !self.library.root.is_empty() {
				text(doc, form, "ms-meta", &self.scope());
			}
			if !self.entry.origin.is_empty() {
				text(doc, form, "ms-meta", &self.entry.origin);
			}
			if self.entry.reference {
				doc.remove(actions);
				text(doc, form, "ms-code", &self.entry.text);
				batch::reference(doc, body, &self.entry);
				return;
			}
			let names = part(doc, form, "ms-row");
			let name = part(doc, names, "ms-edit-field");
			text(doc, name, "ms-caption", &tr!("snips.name"));
			let name = field(doc, name, "ms-name", &tr!("snips.name"), &self.entry.name);
			let group = part(doc, names, "ms-edit-field");
			text(doc, group, "ms-caption", &tr!("quick_editor.scene"));
			let group = field(doc, group, "ms-group", &tr!("snips.group"), &self.entry.group);
			doc.set_attr(group, "placeholder", tr!("snips.general").into_owned());
			text(doc, form, "ms-caption", &tr!("quick_editor.command"));
			let payload = field(doc, form, "ms-input", &tr!("snips.text"), &self.entry.text);
			let fields = quick_edit::Fields { name, group, payload };
			text(
				doc,
				form,
				"ms-meta",
				&tr!("quick_editor.tip", arg = "{{name}}", file = "{{file:path}}"),
			);
			editor.draw(doc, form, fields);
			let row = actions;
			let read = move |doc: &Document, p: &mut Panel| {
				fields.read(doc, &mut p.entry);
			};
			if self.quick_scene.is_some() {
				doc.add_class(row, "ms-direct-actions");
				button(doc, row, body, "ms-cancel", &tr!("mint_settings.cancel"), |doc, p| {
					p.dialog.dismiss(doc);
					Ok(())
				});
			}
			let save = button(doc, row, body, "ms-save", &tr!("snips.save"), move |doc, p| {
				read(doc, p);
				if p.entry.name.is_empty() {
					return Err(tr!("snips.name").into_owned());
				}
				p.entry.params()?;
				let index = p.selected.filter(|i| !p.library.rows[*i].name.is_empty());
				editor.save(&mut p.library, index, Some(p.entry.clone()))?;
				if let Some(saved) = &p.quick_scene {
					// Match the spelling of the first row, as in the dock's
					// case-insensitive scene picker.
					let key = p.entry.group.to_lowercase();
					let scene = p
						.library
						.rows
						.iter()
						.find(|e| e.group.to_lowercase() == key);
					saved.set(scene.map(|e| e.group.clone()));
				}
				p.query.clear();
				p.list(doc);
				Ok(())
			});
			if self.quick_scene.is_some() {
				stencil_kit::focus::focus(doc, name);
				return;
			}
			if self.library.action_tag(&self.entry).is_some() {
				let status = part(doc, body, "ms-meta");
				doc.add_class(status, "ms-copy-status");
				doc.set_attr(status, "hidden", true);
				button(doc, row, body, "ms-copy-ref", &tr!("action_ref.copy"), move |doc, p| {
					read(doc, p);
					suggest::copy(doc, p, status)
				});
			}
			button(doc, row, body, "ms-draft", &tr!("snips.save_draft"), move |doc, p| {
				read(doc, p);
				p.save_draft(doc)
			});
			let preview =
				button(doc, row, body, "ms-preview", &tr!("snips.preview"), move |doc, p| {
					read(doc, p);
					p.preview(doc)
				});
			doc.remove_class(preview, "accent");
			doc.add_class(preview, "ghost");
			doc.append(row, save);
		});
	}

	fn preview(&self, doc: &mut Document) -> Result {
		let keys = self.entry.params()?;
		if keys.is_empty() {
			self.review(doc, vec![])
		} else {
			self.arguments(doc, keys);
			Ok(())
		}
	}

	fn save_draft(&mut self, doc: &mut Document) -> Result {
		let mut draft = self.entry.clone();
		draft.name.clear();
		let slot = self.library.draft(&draft.group);
		if let Some(i) = slot
			&& self.library.rows[i] != draft
		{
			self.dialog.set_body(doc, |doc, body| {
				text(doc, body, "ms-title", &tr!("snips.replace_question"));
				text(doc, body, "ms-meta", &self.scope());
				text(doc, body, "ms-title", &self.scene());
				text(doc, body, "ms-meta", &tr!("snips.previous"));
				text(doc, body, "ms-code", &self.library.rows[i].text);
				text(doc, body, "ms-meta", &tr!("snips.replacement"));
				text(doc, body, "ms-code", &draft.text);
				let row = part(doc, body, "ms-row");
				button(doc, row, body, "ms-edit", &tr!("snips.back"), |doc, p| {
					p.edit(doc);
					Ok(())
				});
				button(doc, row, body, "ms-replace", &tr!("snips.replace"), move |doc, p| {
					p.library.update(Some(i), Some(draft.clone()))?;
					p.query.clear();
					p.list(doc);
					Ok(())
				});
			});
		} else {
			self.library.update(slot, Some(draft))?;
			self.query.clear();
			self.list(doc);
		}
		Ok(())
	}

	fn arguments(&self, doc: &mut Document, keys: Vec<String>) {
		self.dialog.set_body(doc, |doc, body| {
			text(doc, body, "ms-code", &self.entry.text);
			text(doc, body, "ms-meta", &tr!("snips.literal"));
			let mut fields = Vec::new();
			for key in keys {
				text(doc, body, "ms-title", &key);
				let id = argument_field(doc, self.dialog, body, &key, "");
				fields.push((key, id));
			}
			let row = part(doc, body, "ms-row");
			button(doc, row, body, "ms-edit", &tr!("snips.back"), |doc, p| {
				p.edit(doc);
				Ok(())
			});
			button(doc, row, body, "ms-preview", &tr!("snips.preview"), move |doc, p| {
				let args = fields
					.iter()
					.map(|(k, id)| (k.clone(), doc.input_value(*id).to_owned()))
					.collect();
				p.review(doc, args)
			});
		});
	}

	fn review(&self, doc: &mut Document, args: Vec<(String, String)>) -> Result {
		let output = self.entry.expand(&args)?;
		let dialog = self.dialog;
		let entry = self.entry.clone();
		let anchor = doc.children(dialog.body)[0];
		let binding = self.binding.clone();
		let epoch = binding::epoch(doc);
		defer(doc, move |app| {
			if !app.ui.contains(anchor) || !dialog.is_open(&app.ui) {
				return;
			}
			app.stage.reclaim_terms(&mut app.session);
			let current = (epoch == binding::epoch(&app.ui))
				.then(|| binding.targets(app))
				.flatten();
			app.ui.with_node_state::<Panel, _>(dialog.body, |doc, p| {
				dialog.set_body(doc, |doc, body| {
					let row = part(doc, body, "ms-row");
					button(doc, row, body, "ms-edit", &tr!("snips.back"), |doc, p| {
						p.edit(doc);
						Ok(())
					});
					text(doc, body, "ms-title", &p.scope());
					if !entry.group.is_empty() {
						text(doc, body, "ms-meta", &entry.group);
					}
					for (name, value) in &args {
						text(doc, body, "ms-meta", &format!("{name} = {value}"));
					}
					text(doc, body, "ms-code", &output);
					let Some(targets) = current else {
						text(doc, body, "ms-meta", &tr!("snip_target.again"));
						return;
					};
					if !binding.direct() {
						text(doc, body, "ms-title", &binding.label());
						for target in &targets {
							text(doc, body, "ms-meta", &target.summary());
						}
						text(doc, body, "ms-meta", &tr!("snip_target.review"));
						batch::intent(doc, body, args, true);
						return;
					}
					let target = targets[0].clone();
					text(doc, body, "ms-title", &target.label());
					text(doc, body, "ms-meta", &tr!("snips.check"));
					let bar = part(doc, body, "ms-row");
					doc.set_state(doc.root(), VisibleApproval { owner: bar, dialog });
					reactive::install::<Approval>(doc, bar, (dialog, target.pane));
					batch::many(doc, bar, body, args.clone());
					for send in [false, true] {
						let binding = binding.clone();
						let target = target.clone();
						let entry = entry.clone();
						let output = output.clone();
						let args = args.clone();
						let (class, label) = if send {
							("ms-send", tr!("snips.send"))
						} else {
							("ms-fill", tr!("snips.fill"))
						};
						button(doc, bar, body, class, &label, move |doc, p| {
							let journal = history::Journal::for_library(doc, &p.library);
							p.library.current()?;
							if entry != p.entry || entry.expand(&args)? != output {
								return Err(tr!("snips.changed").into_owned());
							}
							let target = target.clone();
							let binding = binding.clone();
							let tag = p.library.action_tag(&entry);
							let library = p.library.clone();
							let entry = entry.clone();
							let output = output.clone();
							defer(doc, move |app| {
								if !app.ui.contains(bar) || !dialog.is_open(&app.ui) {
									return;
								}
								app.stage.reclaim_terms(&mut app.session);
								if epoch != focus_epoch(&app.ui)
									|| !binding.origin.as_ref().is_some_and(|o| o.current(app))
									|| Target::capture(app).as_ref() != Some(&target)
								{
									journal.single(send, false, tag);
									app.ui.with_node_state::<Panel, _>(body, |doc, p| {
										p.edit(doc);
										dialog.set_error(doc, Some(&tr!("snips.blocked")));
									});
									return;
								}
								match quick_input::confirmed(
									app, target, epoch, library, entry, send, &output,
								) {
									Ok(()) => dialog.close(&mut app.ui),
									Err(message) => dialog.set_error(&mut app.ui, Some(&message)),
								}
							});
							Ok(())
						});
					}
				});
			});
		});
		Ok(())
	}
}

pub(super) fn open(app: &mut Tern) {
	open_project(app, Path::new(""));
}

/// An empty root selects the global library. A terminal's directory is only a
/// suggestion in the project chooser, never an implicit scope.
pub(super) fn open_project(app: &mut Tern, root: &Path) {
	if !super::mint::enabled() {
		return;
	}
	let db = if root.as_os_str().is_empty() {
		Ok(String::new())
	} else {
		snippets::project(root)
	}
	.and_then(Library::open);
	let library = match db {
		Ok(db) => db,
		Err(e) => return mint_blocks::error(app, &e),
	};
	open_library(app, library, None, false);
}

/// The settings list validates the selected snapshot on its worker first.
/// Open the same editor and target review path used by the terminal command.
pub(super) fn open_library(app: &mut Tern, library: Library, selected: Option<usize>, edit: bool) {
	open_panel(app, library, selected, edit, None);
}

pub(super) fn open_for_dock(app: &mut Tern, library: Library) -> Option<DialogHandle> {
	open_panel(app, library, None, false, None)
}

pub(super) fn edit_quick(
	app: &mut Tern,
	library: Library,
	at: Option<usize>,
	group: &str,
	initial: &str,
	saved_scene: SavedScene,
) -> Option<DialogHandle> {
	saved_scene.set(None);
	if let Some(i) = at {
		let entry = library.rows.get(i)?;
		if entry.reference {
			return open_panel(app, library, at, true, None);
		}
		if entry.name.is_empty() {
			return None;
		}
	}
	open_panel(app, library, at, true, Some((group, initial, saved_scene)))
}

fn open_panel(
	app: &mut Tern,
	library: Library,
	selected: Option<usize>,
	edit: bool,
	quick: Option<(&str, &str, SavedScene)>,
) -> Option<DialogHandle> {
	if !super::mint::enabled() || selected.is_some_and(|i| i >= library.rows.len()) {
		return None;
	}
	app.stage.reclaim_terms(&mut app.session);
	let binding = binding::Binding::open(app, &library.root);
	let directory = if library.root.is_empty() {
		app.session
			.focused()
			.filter(|p| p.dir.host.is_none())
			.map(|p| p.dir.path.display().to_string())
			.unwrap_or_default()
	} else {
		library.root.clone()
	};
	let quick_only = quick.is_some();
	let dialog = if quick_only {
		let title = if selected.is_some() {
			tr!("quick_editor.edit")
		} else {
			tr!("quick_editor.new")
		};
		let base = Dialog::new(title);
		if library.root.is_empty() {
			base
		} else {
			base.subtitle(library.root.clone())
		}
	} else {
		Dialog::new(tr!("snips.title")).subtitle(binding.subtitle(app))
	};
	let dialog = dialog
		.no_cancel()
		.dismiss_on_backdrop()
		.open(&mut app.ui, app.regions.panel);
	let doc = &mut app.ui;
	doc.add_class(dialog.layer, "tn-mint-snippets");
	if quick_only {
		doc.add_class(dialog.layer, "ms-direct");
	}
	doc.attach_component_sheets(dialog.layer, stencil_kit::DIALOG_HOST, &[SHEET]);
	let entry = selected
		.map(|i| library.rows[i].clone())
		.unwrap_or_else(|| Entry {
			group: quick.as_ref().map_or("", |(group, ..)| *group).to_owned(),
			text: quick
				.as_ref()
				.map_or("", |(_, initial, _)| *initial)
				.to_owned(),
			..Entry::default()
		});
	let mut state = Panel {
		dialog,
		library,
		directory,
		binding,
		selected,
		entry,
		query: String::new(),
		editor: None,
		quick_scene: quick.map(|(_, _, saved)| saved),
	};
	if edit {
		state.edit(doc);
	} else {
		state.list(doc);
	}
	doc.set_state(dialog.body, state);
	if !quick_only {
		binding::watch(doc, dialog);
	}
	Some(dialog)
}

#[cfg(test)]
mod tests {
	#[test]
	fn holding_sessions_are_never_snippet_targets() {
		for name in ["Mint-Kept", "Mint-Retained", "MINT-KEPT", "mint-retained"] {
			assert!(super::holding(name));
		}
		assert!(!super::holding("Mint-Kept-demo"));
	}

	#[test]
	fn common_password_prompts_block_dispatch() {
		for prompt in
			["Password: ", "Enter passphrase for key:", "输入密码（隐藏）：", "請輸入驗證碼"]
		{
			assert!(super::sensitive(prompt));
		}
		assert!(!super::sensitive("PS C:\\demo> "));
	}
}

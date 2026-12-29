//! The shell, fields, action preview and run grant all stay with the same
//! Surface. Moving only rearranges existing leaves (including a borrowed
//! leaf for Peek). Never infer a binding from a pane title or command line.
use std::{cell::Cell, rc::Rc};

use stencil_i18n::tr;
use stencil_kit::MenuItem;
use stencil_ui::{Document, NodeId, Tag, ui};
use tern_icons::Icon;

use super::{Target, Tern, defer, dialogs, mint_blocks};
use crate::{
	layout::{Dir, Place},
	session::{Landing, ToolOrigin},
	view::{stage, summon},
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Position {
	#[default]
	Block,
	Side,
	Peek,
	Back,
}

impl Position {
	fn label(self, terminal: u64) -> String {
		match self {
			Self::Side => tr!("mint_panel.side").into_owned(),
			Self::Block => tr!("mint_panel.block").into_owned(),
			Self::Peek => tr!("mint_panel.peek").into_owned(),
			Self::Back => tr!("mint_panel.back", pane = terminal),
		}
	}

	fn icon(self) -> Icon {
		match self {
			Self::Side => Icon::DockRight,
			Self::Block => Icon::TabsH,
			Self::Peek => Icon::Pip,
			Self::Back => Icon::ArrowLeft,
		}
	}
}

#[derive(Clone)]
pub(super) struct Placement {
	origin:   Option<ToolOrigin>,
	position: Cell<Position>,
}

impl Placement {
	pub(super) fn new(app: &Tern, target: Target) -> Self {
		let s = &app.session;
		// Explicit split and PiP requests already have a destination.
		let origin = match target.landing {
			Landing::Beside | Landing::Tab => ToolOrigin::capture(s),
			_ => None,
		};
		Self { origin, position: Cell::default() }
	}

	pub(super) fn options(self: &Rc<Self>, doc: &mut Document, body: NodeId) {
		let Some(origin) = self.origin.as_ref() else {
			return;
		};
		let row = dialogs::node(doc, body, Tag::Div, "mb-head mt-place", "");
		for (position, class) in [
			(Position::Block, "mt-show-block"),
			(Position::Side, "mt-show-side"),
			(Position::Peek, "mt-show-peek"),
		] {
			let selected = self.clone();
			let button = dialogs::node(doc, row, Tag::Button, class, &position.label(origin.terminal));
			doc.add_classes(button, "btn sm");
			let active = self.position.get() == position;
			doc.toggle_class(button, "on", active);
			doc.set_attr(button, "aria-pressed", active.to_string());
			doc.on_event(button, stencil_ui::EventKind::Click, move |doc, _| {
				selected.position.set(position);
				for child in doc.children(row).to_vec() {
					doc.toggle_class(child, "on", button == child);
					doc.set_attr(child, "aria-pressed", (button == child).to_string());
				}
			});
		}
		dialogs::line(doc, body, "mt-note", &tr!("mint_panel.destination", pane = origin.terminal));
	}

	pub(super) fn open(
		self,
		app: &mut Tern,
		target: Target,
		argv: Vec<String>,
		title: String,
		observer: crate::mint_actions::Observer,
	) {
		let landing = match target.landing {
			Landing::Beside => Landing::Tab,
			other => other,
		};
		if !target.matches(app)
			|| self
				.origin
				.as_ref()
				.is_some_and(|o| ToolOrigin::capture(&app.session).as_ref() != Some(o))
			|| !app.session.open_mint_tool(argv, landing, title, observer)
		{
			return unavailable(app);
		}
		let Some(origin) = self.origin else {
			app.render();
			return;
		};
		let Some(pane) = app.session.focus_id().filter(|&id| id != origin.terminal) else {
			return unavailable(app);
		};
		let Some(tool) = app.session.pane_mut(pane) else {
			return unavailable(app);
		};
		tool.mint_tool = Some(origin);
		present(app, pane, self.position.get());
	}
}

fn unavailable(app: &mut Tern) {
	mint_blocks::error(app, &tr!("mint_panel.unavailable"));
	app.render();
}

fn present(app: &mut Tern, id: u64, position: Position) {
	let s = &app.session;
	let Some(origin) = s
		.pane(id)
		.and_then(|p| p.mint_tool.as_ref())
		.filter(|o| o.available(s, id))
	else {
		return unavailable(app);
	};
	let terminal = origin.terminal;
	let width = app
		.stage
		.pane_root(terminal)
		.map(|root| app.ui.rect(root).raw().w)
		.unwrap_or_default();
	let floor = stage::floor(app);
	let s = &mut app.session;
	if s.is_summoned(id) {
		s.send_back(id);
	}
	match position {
		Position::Side => {
			if s.tab_of(id) != s.tab_of(terminal) {
				if !s.move_pane(id, terminal, Place::Edge(Dir::Right)) {
					return unavailable(app);
				}
				let share = if width > 0.0 {
					(380. / width).clamp(0.22, 0.62)
				} else {
					0.38
				};
				s.set_share(id, share, floor);
			}
			s.focus(id);
		},
		Position::Block => {
			s.move_pane_to_new_tab(id);
			s.focus(id);
		},
		Position::Peek => {
			if s.tab_of(id) == s.tab_of(terminal) && !s.move_pane_to_new_tab(id) {
				return unavailable(app);
			}
			s.focus(terminal);
			summon::peek(app, id);
			return;
		},
		Position::Back => s.focus(terminal),
	}
	app.render();
}

const ACTIONS: [Position; 4] = [Position::Side, Position::Peek, Position::Block, Position::Back];

fn history(app: &mut Tern, id: u64) {
	if let Some(reports) = app.session.pane(id).and_then(|p| p.mint_reports.as_ref()) {
		let journal = reports.journal.clone();
		crate::view::mint_snippets::tool_history(app, &journal);
	}
}

pub(in crate::view) fn menu(app: &Tern, pane: Option<u64>) -> Vec<MenuItem> {
	let s = &app.session;
	let mut items: Vec<_> = s
		.panes
		.iter()
		.filter_map(|tool| {
			let origin = tool.mint_tool.as_ref()?;
			let id = tool.id;
			if (pane != Some(id) && pane != Some(origin.terminal)) || !origin.available(s, id) {
				return None;
			}
			let actions = ACTIONS
				.into_iter()
				.map(|mode| {
					MenuItem::new(mode.label(origin.terminal))
						.lead(mode.icon())
						.on_click(move |doc: &mut Document| {
							defer(doc, move |app| present(app, id, mode));
						})
				})
				.collect();
			Some(MenuItem::submenu(format!("{} · #{id}", tool.label()), actions).lead(Icon::DockRight))
		})
		.collect();
	if let Some(id) = pane.filter(|id| s.pane(*id).is_some_and(|p| p.mint_reports.is_some())) {
		if let Some(origin) = s
			.pane(id)
			.and_then(|p| p.mint_tool.clone())
			.filter(|o| o.available(s, id))
		{
			items.push(
				MenuItem::new(format!("{} · #{}", tr!("snip_target.open"), origin.terminal))
					.lead(Icon::Terminal)
					.on_click(move |doc: &mut Document| {
						let expected = origin.clone();
						defer(doc, move |app| {
							app.stage.reclaim_terms(&mut app.session);
							let s = &app.session;
							if !matches!(s.focus_id(),Some(f) if f==id||f==expected.terminal)
								|| !expected.available(s, id)
							{
								return unavailable(app);
							}
							crate::view::mint_snippets::open(app);
						});
					}),
			);
		}
		items.push(
			MenuItem::new(tr!("action_run.history").into_owned())
				.lead(Icon::History)
				.on_click(move |doc: &mut Document| defer(doc, move |app| history(app, id))),
		);
	}
	items
}

pub(in crate::view) fn header(doc: &mut Document, bar: NodeId, id: u64, terminal: u64) {
	ui!(patch doc,bar=>
		<span class="mt-toolbar">
			<button class="icon-btn mt-panel-history" title={tr!("action_run.history").into_owned()} aria-label={tr!("action_run.history").into_owned()}
				on:pointerdown={|_,ev|ev.stop()}
				on:click={move|doc,_|defer(doc,move|app|history(app,id))}>
				<i:{Icon::History}/>
			</button>
			for position in ACTIONS, key = position as u8 {
				<button class={match position {
					Position::Side=>"icon-btn mt-panel-side",
					Position::Peek=>"icon-btn mt-panel-peek",
					Position::Block=>"icon-btn mt-panel-block",
					Position::Back=>"icon-btn mt-panel-back",
				}}
					title={position.label(terminal)} aria-label={position.label(terminal)}
					on:pointerdown={|_,ev|ev.stop()}
					on:click={move|doc,_|defer(doc,move|app|present(app,id,position))}>
					<i:{position.icon()}/>
					if position==Position::Back { <span>{format!("#{terminal}")}</span> }
				</button>
			}
		</span>
	);
}

pub(in crate::view) fn escape_target(app: &Tern) -> Option<u64> {
	let s = &app.session;
	let tool = s.focused()?;
	let origin = tool.mint_tool.as_ref()?;
	if !s.summoned().is_empty() || !origin.available(s, tool.id) {
		return None;
	}
	if app.ui.focused().is_some_and(|f| {
		crate::view::keys::is_field(app, f)
			|| app
				.ui
				.closest(f, "[contenteditable=true],[role=combobox],[role=listbox]")
				.is_some()
	}) {
		return None;
	}
	Some(tool.id)
}

pub(in crate::view) fn escape(app: &mut Tern) -> bool {
	let Some(id) = escape_target(app) else {
		return false;
	};
	present(app, id, Position::Back);
	true
}

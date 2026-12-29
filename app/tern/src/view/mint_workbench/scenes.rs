//! Scene appearance is local to a snippet library. Changing it must not
//! rewrite the commands, their send approvals or an unsaved scratchpad.
use std::{cell::Cell, rc::Rc};

use stencil_kit::{Dialog, DialogSize, Segmented, SegmentedAction, TextField};

use super::*;

pub(super) fn badge(c: &Catalog, group: &str, index: usize) -> Badge {
	c.scenes
		.badge(group)
		.unwrap_or_else(|| default_badge(index))
}

fn default_badge(index: usize) -> Badge {
	let colors = [Tone::Green, Tone::Amber, Tone::Blue, Tone::Purple, Tone::Cyan, Tone::Red];
	Badge { symbol: Symbol::Folder, tone: colors[index % colors.len()] }
}

pub(super) fn symbol_icon(s: Symbol) -> Icon {
	match s {
		Symbol::Folder => Icon::Folder,
		Symbol::Terminal => Icon::Terminal,
		Symbol::Server => Icon::Server,
		Symbol::Cpu => Icon::Cpu,
		Symbol::Plug => Icon::Plug,
		Symbol::Web => Icon::Globe,
	}
}

fn appearance(doc: &mut Document, body: NodeId, choice: Rc<Cell<Badge>>) {
	let icons = [
		(Symbol::Folder, "folder", tr!("workbench.icon_folder")),
		(Symbol::Terminal, "terminal", tr!("workbench.icon_terminal")),
		(Symbol::Server, "server", tr!("workbench.icon_server")),
		(Symbol::Cpu, "chip", tr!("workbench.icon_chip")),
		(Symbol::Plug, "plug", tr!("workbench.icon_port")),
		(Symbol::Web, "web", tr!("workbench.icon_web")),
	];
	let mut options = Segmented::default().class("mode-seg mw-symbol");
	for (symbol, key, label) in &icons {
		options = options.icon_option(*key, symbol_icon(*symbol), label.clone());
		if *symbol == choice.get().symbol {
			options = options.value(*key);
		}
	}
	let segment = doc.mount_component::<Segmented>(body, options);
	doc.set_attr(segment, "aria-label", tr!("workbench.icon").into_owned());
	let value = choice.clone();
	doc.on_action::<SegmentedAction>(segment, move |_, action| {
		let SegmentedAction::Select(key) = action;
		if let Some((symbol, ..)) = icons.iter().find(|(_, k, _)| key == *k) {
			value.set(Badge { symbol: *symbol, ..value.get() });
		}
		true
	});
	mint_snippets::swatches(doc, body, choice.get().tone, move |tone| {
		choice.set(Badge { tone, ..choice.get() })
	});
}

pub(super) fn edit(app: &mut Tern, create: bool) {
	let w = &app.workbench;
	let Some(c) = &w.catalog else { return };
	let group = w.group.clone();
	let generation = w.load;
	let (title, initial) = if create {
		(tr!("workbench.new_scene"), default_badge(c.groups.len()))
	} else {
		let index = c.groups.iter().position(|g| *g == group).unwrap_or(0);
		(tr!("workbench.appearance"), badge(c, &group, index))
	};
	let badge = Rc::new(Cell::new(initial));
	let chosen = badge.clone();
	let owner = Rc::new(Cell::new(None::<(DialogHandle, Option<NodeId>)>));
	let confirm = owner.clone();
	let mut builder = Dialog::new(title).size(DialogSize::Sm).icon(if create {
		Icon::FolderPlus
	} else {
		symbol_icon(initial.symbol)
	});
	if !create {
		builder = builder.subtitle(actions::scene_label(&group));
	}
	let dialog = builder
		.primary(tr!("mint_settings.save"), move |doc| {
			let Some((dialog, input)) = confirm.get() else {
				return;
			};
			let (name, edit) = match input {
				Some(n) => (doc.input_value(n).trim().to_owned(), SceneEdit::Create(chosen.get())),
				None => (group.clone(), SceneEdit::Appearance(chosen.get())),
			};
			defer(doc, move |app| {
				if !dialog.is_open(&app.ui)
					|| !app.workbench.open
					|| app.session.is_locked(app.session.space)
				{
					return;
				}
				let w = &mut app.workbench;
				let result = if !w.loading
					&& w.load == generation
					&& let Some(c) = &mut w.catalog
				{
					c.scenes.update(&c.library, &name, edit)
				} else {
					Err(tr!("snips.changed").into_owned())
				};
				if let Err(e) = result {
					return dialog.set_error(&mut app.ui, Some(&e));
				}
				dialog.close(&mut app.ui);
				w.select(&app.ui, name);
				let scope = w.root.clone();
				reload(app, scope);
			});
		})
		.open(&mut app.ui, app.regions.panel);
	app.ui
		.attach_component_sheets(dialog.layer, stencil_kit::DIALOG_HOST, &[mint_snippets::SHEET]);
	dialog.set_body(&mut app.ui, |doc, body| {
		let name = create.then(|| {
			let field = TextField::<()>::default()
				.label(tr!("quick_editor.scene"))
				.render(doc, body);
			doc.add_class(field.input, "mw-scene-name");
			doc.set_attr(field.input, "autocomplete", "off");
			doc.set_attr(field.input, "spellcheck", "false");
			field.focus(doc);
			field.input
		});
		owner.set(Some((dialog, name)));
		appearance(doc, body, badge);
	});
}

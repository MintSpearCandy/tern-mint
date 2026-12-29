//! Exact settings spellings only. Query the active keymap on demand, without
//! recording presses, consulting the focused pane or retaining a search
//! history.

use std::cell::Cell;

use stencil_kit::Dialog;
use stencil_ui::{EventKind, NodeId};

use super::{super::model_cell, *};

pub(super) fn row(doc: &mut Document, prefs: kit::Prefs, sec: NodeId) {
	let ctl =
		actions(doc, prefs, sec, &tr!("prefs.keyboard.review"), &tr!("prefs.keyboard.review_hint"));
	let button = doc.create(Tag::Button);
	doc.append(ctl, button);
	ui!(patch doc, button =>
		<button class="btn sm tn-key-review" on:click={move |doc: &mut Document, _| open(doc, prefs)}>{tr!("prefs.keyboard.check")}</button>
	);
}

fn open(doc: &mut Document, prefs: kit::Prefs) {
	let nodes = Rc::new(Cell::new(None::<(NodeId, NodeId)>));
	let submit = nodes.clone();
	let dialog = Dialog::new(tr!("prefs.keyboard.review"))
		.cancel(tr!("stage.ask.close_action"))
		.primary(tr!("prefs.keyboard.check"), move |doc| {
			if let Some((input, output)) = submit.get()
				&& prefs.is_open(doc)
			{
				let map = keymap::current();
				let text = doc.input_value(input);
				let lines = inspect(&map, text, &model_cell(doc, prefs).borrow().plugin_commands);
				clear(doc, output);
				doc.remove_attr(output, "hidden");
				for (class, value) in lines {
					let line = doc.create(Tag::Div);
					doc.add_class(line, class);
					doc.append(output, line);
					doc.append_text(line, &value);
				}
			}
		})
		.open(doc, prefs.root());
	const STYLE: stencil_ui::Sheet = stencil_ui::sheet!("review.css");
	doc.add_class(dialog.layer, "tn-key-check");
	doc.attach_component_sheets(dialog.layer, stencil_kit::DIALOG_HOST, &[STYLE]);
	dialog.set_body(doc, |doc, body| {
		let input = doc.create(Tag::Input);
		doc.add_class(input, "pf-in");
		doc.add_class(input, "tn-key-query");
		doc.set_attr(input, "aria-label", tr!("prefs.keyboard.review").into_owned());
		doc.set_attr(input, "placeholder", tr!("prefs.keyboard.review_example").into_owned());
		doc.set_attr(input, "autocomplete", "off");
		doc.set_attr(input, "spellcheck", "false");
		doc.append(body, input);
		let note = doc.create(Tag::Div);
		doc.add_class(note, "tn-key-note");
		doc.append(body, note);
		doc.append_text(note, &tr!("prefs.keyboard.review_scope"));
		let output = doc.create(Tag::Div);
		doc.add_class(output, "tn-key-results");
		doc.set_attr(output, "hidden", "");
		doc.set_attr(output, "role", "status");
		doc.set_attr(output, "aria-live", "polite");
		doc.append(body, output);
		nodes.set(Some((input, output)));
		doc.on_event(input, EventKind::Input, move |doc, _| {
			if !doc.children(output).is_empty() {
				clear(doc, output);
				doc.set_attr(output, "hidden", "");
			}
		});
		if let Some(check) = dialog.primary {
			doc.on_event(input, EventKind::KeyDown, move |doc, ev| {
				if ev.key == Some(Key::Enter) && ev.mods == Modifiers::default() {
					ev.prevent();
					ev.stop();
					doc.click(check);
				}
			});
		}
	});
}

fn clear(doc: &mut Document, output: NodeId) {
	for child in doc.children(output).to_vec() {
		doc.remove(child);
	}
}

fn inspect(map: &Keymap, query: &str, plugins: &PluginCommands) -> Vec<(&'static str, String)> {
	let Some(keys) = map.read_binding(query) else {
		return vec![("tn-key-invalid", tr!("prefs.keyboard.review_invalid").into_owned())];
	};
	let mut lines = Vec::new();
	// Keep the exact candidate order, including scoped plugin overrides.
	// Action's Display can contain the entire payload of a text binding.
	for (index, action) in map.get(&keys).iter().enumerate() {
		let plugin = plugin_command(action, plugins);
		let name = match action {
			Action::Send(_) => tr!("prefs.keyboard.send_text").into_owned(),
			Action::Plugin(_) if plugin.is_none() => tr!("prefs.keyboard.review_plugin").into_owned(),
			_ => label(action, plugin),
		};
		lines.push(("tn-key-command", format!("{}. {name}", index + 1)));
		let context = match plugin.and_then(|cmd| cmd.block.as_deref()) {
			Some(block) => tr!("prefs.keyboard.context_plugin_block", block = block),
			None => hint(action),
		};
		if !context.is_empty() {
			lines.push(("tn-key-context", context));
		}
	}
	if map.unbinds(&keys) {
		lines.push(("tn-key-unbound", tr!("prefs.keyboard.review_unbound").into_owned()));
	}
	if map.starts(&keys) {
		let examples = map
			.binds()
			.iter()
			.filter(|(binding, actions)| {
				binding.len() > keys.len() && binding.starts_with(&keys) && !actions.is_empty()
			})
			.take(6)
			.map(|(binding, _)| keymap::spelled(binding))
			.collect::<Vec<_>>()
			.join("  ·  ");
		lines.push(("tn-key-prefix", tr!("prefs.keyboard.review_prefix").into_owned()));
		lines.push(("tn-key-next", examples));
	}
	if lines.is_empty() {
		lines.push(("tn-key-none", tr!("prefs.keyboard.review_none").into_owned()));
	}
	lines
}

#[cfg(test)]
mod tests {
	use super::*;

	fn sample() -> Keymap {
		let mut settings = Settings::default();
		settings.keybinds.extend([
			(
				"f8".into(),
				Binding::Many(vec!["find_older".into(), "text:private_test_payload".into()]),
			),
			("f9".into(), Binding::One("unbind".into())),
			("f10>c".into(), Binding::One("new_tab".into())),
			("f10>x".into(), Binding::One("palette".into())),
		]);
		let (map, errors) = Keymap::new(&settings, &PluginKeys::default());
		assert!(errors.is_empty(), "{errors:?}");
		map
	}

	#[test]
	fn distinguishes_invalid_absent_unbound_and_prefix() {
		let map = sample();
		let query = |s| inspect(&map, s, &PluginCommands::default());
		assert_eq!(query("not-a-key")[0].0, "tn-key-invalid");
		assert_eq!(query("f10>z")[0].0, "tn-key-none");
		assert_eq!(query("f9")[0].0, "tn-key-unbound");
		let prefix = query("f10");
		assert_eq!(prefix[0].0, "tn-key-prefix");
		assert!(prefix[1].1.to_lowercase().contains("f10>c"));
		assert_eq!(query(" f10>x ")[0].0, "tn-key-command");
	}

	#[test]
	fn lookup_keeps_priority_and_never_renders_the_send_payload() {
		let map = sample();
		let keys = map.read_binding("f8").unwrap();
		let before = map.get(&keys).to_vec();
		let rows = inspect(&map, "f8", &PluginCommands::default());
		assert_eq!(rows[0].1, format!("1. {}", label(&Action::FindStep(true), None)));
		assert_eq!(rows[1].0, "tn-key-context");
		assert_eq!(rows[2].1, format!("2. {}", tr!("prefs.keyboard.send_text")));
		assert!(
			rows
				.iter()
				.all(|(_, text)| !text.contains("private_test_payload"))
		);
		assert_eq!(map.get(&keys), before);
	}
}

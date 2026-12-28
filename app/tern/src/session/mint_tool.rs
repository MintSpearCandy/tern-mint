use super::Session;

/// A reviewed tool can follow its original live terminal within one Session.
/// Its child process owns every field and permission. This is layout state
/// only.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ToolOrigin {
	pub(crate) terminal: u64,
	instance:            u64,
	session:             crate::mint_store::projects::Identity,
}

impl ToolOrigin {
	pub(crate) fn capture(s: &Session) -> Option<Self> {
		let p = s.focused()?;
		let session = crate::mint_store::projects::Identity::capture(s)?;
		let origin = Self { terminal: p.id, instance: p.instance, session };
		(s.summoned().is_empty() && origin.current(s)).then_some(origin)
	}

	fn movable(s: &Session, id: u64) -> bool {
		s.pane_space(id) == Some(s.space)
			&& s.tab_of(id).is_some()
			&& !s.on_plane(id)
			&& !s.is_pip(id)
			&& !s.indivisible(id)
			&& !s.is_glimpse(id)
			&& s.nav.choosing != Some(id)
			&& s.pane(id).is_some_and(|p| {
				p.alive() && p.body.is_program() && !p.hibernated && !p.restarting && p.plugin.is_none()
			})
	}

	fn current(&self, s: &Session) -> bool {
		!s.broadcasting()
			&& !self.session.locked
			&& self.session.id == s.space
			&& self.session.matches(s)
			&& Self::movable(s, self.terminal)
			&& s.pane(self.terminal).is_some_and(|p| {
				p.instance == self.instance
					&& p.mint_tool.is_none()
					&& p
						.term
						.as_ref()
						.is_some_and(|t| !t.screen().surfaces().listening())
			})
	}

	pub(crate) fn available(&self, s: &Session, id: u64) -> bool {
		self.current(s)
			&& Self::movable(s, id)
			&& s.summoned().iter().all(|&p| p == id)
			&& s
				.tab_of(id)
				.is_some_and(|i| s.tabs[i].pips_of(id).is_empty())
			&& s.pane(id).and_then(|p| p.mint_tool.as_ref()) == Some(self)
	}
}

#[cfg(test)]
mod tests {
	use stencil_term::{Inbox, Screen, Terminal};

	use super::*;
	use crate::{session::tests::Played, settings::Settings};

	fn fixture() -> (Session, ToolOrigin, u64) {
		let mut s = Session::new(Settings::default(), std::env::temp_dir(), true);
		let terminal = s.focus_id().unwrap();
		s.pane_mut(terminal).unwrap().term =
			Some(Terminal::remote(Screen::new(80, 24), Played, &Inbox::new()));
		let origin = ToolOrigin::capture(&s).unwrap();
		s.new_tab();
		let id = s.focus_id().unwrap();
		s.pane_mut(id).unwrap().mint_tool = Some(origin.clone());
		assert!(origin.available(&s, id));
		(s, origin, id)
	}

	#[test]
	fn a_tool_cannot_follow_a_replacement_or_another_session() {
		let (mut s, origin, id) = fixture();
		let home = s.space;
		s.new_space(Some(origin.session.name.clone()));
		assert!(!origin.available(&s, id));
		s.switch_space(home);
		assert!(origin.available(&s, id));
		s.pane_mut(origin.terminal).unwrap().instance += 1;
		assert!(!origin.available(&s, id));
		s.close_pane(origin.terminal);
		assert!(!origin.available(&s, id));
		assert!(s.pane(id).is_some());
	}

	#[test]
	fn same_tool_survives_borrowing_and_docking_but_not_restart() {
		use crate::layout::{Dir, Place};
		let (mut s, origin, id) = fixture();
		s.focus(origin.terminal);
		s.summon(id);
		assert!(origin.available(&s, id));
		assert!(s.send_back(id));
		assert_eq!(s.focus_id(), Some(origin.terminal));
		assert!(s.move_pane(id, origin.terminal, Place::Edge(Dir::Right)));
		assert!(origin.available(&s, id));
		s.toggle_broadcast();
		assert!(!origin.available(&s, id));
		s.toggle_broadcast();
		assert!(s.move_pane_to_new_tab(id));
		assert!(origin.available(&s, id));
		s.pane_mut(id).unwrap().reset_for_restart();
		assert!(!origin.available(&s, id));
	}
}

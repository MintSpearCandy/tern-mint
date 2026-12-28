//! No wake, process launch, user profile, clipboard or network. Only the
//! liveness probe is substituted. The real session and store handle moves.
use std::time::{Duration, UNIX_EPOCH};

use super::*;
use crate::{layout::Axis, settings::Settings};

fn process(s: &Session, id: u64) -> Option<Process> {
	let p = s.pane(id)?;
	(!p.hibernated && p.exited.is_none())
		.then_some(Process { pid: u32::try_from(id).ok()?, started: UNIX_EPOCH })
}

fn fixture() -> (tempfile::TempDir, Shelf, Session) {
	let root = tempfile::tempdir().unwrap();
	let s = Session::new(Settings::default(), root.path().to_owned(), true);
	let shelf = Shelf { path: root.path().join("shelf.json"), probe: process, kept: |_, _| true };
	(root, shelf, s)
}

#[test]
fn splits_survive_origin_close_and_return_to_the_exact_destination() {
	let (_root, shelf, mut s) = fixture();
	let home = s.space;
	let sibling = s.focus_id().unwrap();
	s.split(Axis::Row);
	let pane = s.focus_id().unwrap();
	s.pane_mut(pane).unwrap().title = "synthetic".into();
	let first = s.new_space(Some("Lab".to_owned()));
	let second = s.new_space(Some("Lab".to_owned()));
	s.switch_space(home);
	let old = shelf.capture(&s, pane).unwrap();
	shelf.retain(&mut s, &old).unwrap();
	assert_eq!(s.pane_space(sibling), Some(home));
	assert!(shelf.retain(&mut s, &old).is_err());
	s.close_space(home);
	let ticket = shelf.list(&s).unwrap().entries.pop().unwrap();
	assert_eq!(ticket.process, old.process);
	let targets = destinations(&s, &ticket);
	assert_eq!(targets.len(), 2);
	let target = targets.iter().find(|t| t.id == second).unwrap();
	shelf.transfer(&mut s, &ticket, target).unwrap();
	assert_eq!(s.pane_space(pane), Some(second));
	assert_eq!(s.space, second);
	assert_eq!(s.focus_id(), Some(pane));
	assert_eq!(s.pane(pane).unwrap().title, "synthetic");
	assert!(shelf.list(&s).unwrap().entries.is_empty());
	assert!(shelf.transfer(&mut s, &ticket, target).is_err());
	let exact = Destination::from(s.space_of(first).unwrap());
	let moved = shelf.capture(&s, pane).unwrap();
	shelf.transfer(&mut s, &moved, &exact).unwrap();
	assert_eq!(s.pane_space(pane), Some(first));
}

#[test]
fn foreign_session_and_unregistered_panes_are_never_adopted() {
	let (_root, shelf, mut s) = fixture();
	let pane = s.focus_id().unwrap();
	let foreign = s.new_space(Some("mint-kept".into()));
	let other = s.focus_id().unwrap();
	let ticket = shelf.capture(&s, pane).unwrap();
	assert!(shelf.retain(&mut s, &ticket).is_err());
	assert!(shelf.capture(&s, other).is_err());
	assert!(!shelf.path.exists());
	s.rename_space(foreign, "Mint-Retained".into());
	assert!(shelf.capture(&s, other).is_err());
	shelf.retain(&mut s, &ticket).unwrap();
	let held = s.pane_space(pane).unwrap();
	assert!(s.move_pane_to_space(other, held));
	assert_eq!(shelf.list(&s).unwrap().entries.len(), 1);
	assert!(shelf.capture(&s, other).is_err());
	s.rename_space(held, "other".into());
	assert!(shelf.list(&s).is_err());
	assert!(shelf.capture(&s, pane).is_err());
	s.rename_space(held, NAME.into());
	s.spaces.iter_mut().find(|sp| sp.id == held).unwrap().key = webdata::space_key();
	assert!(shelf.list(&s).is_err());
	assert!(shelf.capture(&s, pane).is_err());
}

#[test]
fn reused_pid_changed_target_and_sleep_cannot_redirect_a_move() {
	let (_root, mut shelf, mut s) = fixture();
	let pane = s.focus_id().unwrap();
	let ticket = shelf.capture(&s, pane).unwrap();
	let dest = ticket.source.clone();
	shelf.retain(&mut s, &ticket).unwrap();
	let kept = shelf.capture(&s, pane).unwrap();
	s.set_locked(dest.id, true);
	assert!(shelf.transfer(&mut s, &kept, &dest).is_err());
	s.set_locked(dest.id, false);
	s.rename_space(dest.id, "other".into());
	assert!(shelf.transfer(&mut s, &kept, &dest).is_err());
	let current = Destination::from(s.space_of(dest.id).unwrap());
	s.pane_mut(pane).unwrap().hibernated = true;
	assert_eq!(shelf.list(&s).unwrap().unavailable, 1);
	assert!(shelf.transfer(&mut s, &kept, &current).is_err());
	s.pane_mut(pane).unwrap().hibernated = false;
	shelf.probe =
		|s, id| Some(Process { started: UNIX_EPOCH + Duration::from_secs(10), ..process(s, id)? });
	assert!(shelf.list(&s).unwrap().entries.is_empty());
	assert!(shelf.capture(&s, pane).is_err());
	assert!(shelf.transfer(&mut s, &kept, &current).is_err());
	assert_eq!(s.pane_space(pane), Some(kept.source.id));
}

#[test]
fn unsupported_sources_and_corrupt_store_do_not_change_the_session() {
	let (_root, shelf, mut s) = fixture();
	let pane = s.focus_id().unwrap();
	assert!(live(&s, pane).is_none());
	let ticket = shelf.capture(&s, pane).unwrap();
	s.pane_mut(pane).unwrap().end_on_success = true;
	assert!(shelf.retain(&mut s, &ticket).is_err());
	s.pane_mut(pane).unwrap().end_on_success = false;
	s.set_locked(ticket.source.id, true);
	assert!(shelf.retain(&mut s, &ticket).is_err());
	s.set_locked(ticket.source.id, false);
	std::fs::write(&shelf.path, b"invalid").unwrap();
	assert!(shelf.retain(&mut s, &ticket).is_err());
	assert_eq!(std::fs::read(&shelf.path).unwrap(), b"invalid");
	assert_eq!(s.spaces.len(), 1);
	assert_eq!(s.focus_id(), Some(pane));
}

fn script_retained() -> (tempfile::TempDir, Shelf, Session, u64, u64) {
	let (root, shelf, mut s) = fixture();
	let session = s.new_space_in(Some(LEGACY.into()), Some(root.path().to_owned()));
	let block = s.focus_id().unwrap();
	let tab = s.tabs[s.tab_of(block).unwrap()].id;
	let p = s.pane_mut(block).unwrap();
	p.agent.command = Some("cmd.exe /d /c echo Mint-Retained".into());
	p.exited = Some(0);
	let json = serde_json::json!({ "session": session, "tab": tab, "block": block });
	std::fs::write(root.path().join("retained-session.json"), json.to_string()).unwrap();
	s.new_tab_in(root.path().to_owned());
	let pane = s.focus_id().unwrap();
	(root, shelf, s, block, pane)
}

#[test]
fn preview_is_read_only_and_migration_moves_only_the_confirmed_pane_once() {
	let (root, shelf, mut s, marker, pane) = script_retained();
	let path = root.path().join("retained-session.json");
	let original = std::fs::read(&path).unwrap();
	s.new_tab_in(root.path().to_owned());
	let other = s.focus_id().unwrap();
	let source = s.space;
	let (mut rows, skipped) = shelf.legacy(&s).unwrap();
	assert_eq!((rows.len(), skipped), (2, 0));
	let (ticket, origin) = rows.remove(0);
	assert_eq!(ticket.pane, pane);
	assert!(shelf.capture(&s, pane).is_err());
	assert!(!shelf.path.exists());
	assert!(shelf.list(&s).unwrap().entries.is_empty());
	shelf.migrate(&mut s, &ticket, &origin).unwrap();
	assert_eq!(s.focus_id(), Some(other));
	assert_eq!(s.pane_space(marker), Some(source));
	assert_eq!(s.pane_space(other), Some(source));
	assert_eq!(shelf.list(&s).unwrap().entries[0].process, ticket.process);
	assert!(shelf.migrate(&mut s, &ticket, &origin).is_err());
	assert!(shelf.migrate(&mut s, &rows[0].0, &rows[0].1).is_err(), "new destination");
	let (other_ticket, other_origin) = shelf.legacy(&s).unwrap().0.remove(0);
	shelf.migrate(&mut s, &other_ticket, &other_origin).unwrap();
	assert_eq!(shelf.list(&s).unwrap().entries.len(), 2);
	assert!(shelf.legacy(&s).unwrap().0.is_empty());
	assert_eq!(std::fs::read(path).unwrap(), original);
}

#[test]
fn same_name_incomplete_metadata_or_replaced_marker_is_not_a_source() {
	let (root, mut shelf, mut s, marker, _) = script_retained();
	let path = root.path().join("retained-session.json");
	let raw = std::fs::read(&path).unwrap();
	std::fs::remove_file(&path).unwrap();
	assert!(shelf.legacy(&s).is_err());
	std::fs::write(&path, b"{}").unwrap();
	assert!(shelf.legacy(&s).is_err());
	std::fs::write(path, raw).unwrap();
	let (ticket, origin) = shelf.legacy(&s).unwrap().0.remove(0);
	shelf.kept = |_, _| false;
	assert!(shelf.legacy(&s).is_err());
	shelf.kept = |_, _| true;
	s.pane_mut(marker).unwrap().exited = None;
	assert!(shelf.legacy(&s).is_err());
	s.pane_mut(marker).unwrap().exited = Some(0);
	s.pane_mut(marker).unwrap().dir.path = root.path().join("other");
	assert!(shelf.legacy(&s).is_err());
	s.pane_mut(marker).unwrap().dir.path = root.path().to_owned();
	s.pane_mut(marker).unwrap().agent.command = None;
	assert!(shelf.migrate(&mut s, &ticket, &origin).is_err());
	s.pane_mut(marker).unwrap().agent.command = Some("cmd.exe /d /c echo Mint-Retained".into());
	s.new_space(Some("mint-retained".into()));
	assert!(shelf.legacy(&s).is_err());
	assert!(!shelf.path.exists());
}

#[test]
fn stale_identity_locks_or_process_reuse_reject_migration_without_writing() {
	let (_root, mut shelf, mut s, _, pane) = script_retained();
	let (ticket, origin) = shelf.legacy(&s).unwrap().0.remove(0);
	shelf.probe =
		|s, id| Some(Process { started: UNIX_EPOCH + Duration::from_secs(1), ..process(s, id)? });
	assert!(shelf.migrate(&mut s, &ticket, &origin).is_err());
	shelf.probe = process;
	s.set_locked(ticket.source.id, true);
	assert!(shelf.migrate(&mut s, &ticket, &origin).is_err());
	s.set_locked(ticket.source.id, false);
	s.pane_mut(pane).unwrap().hibernated = true;
	assert!(shelf.migrate(&mut s, &ticket, &origin).is_err());
	s.pane_mut(pane).unwrap().hibernated = false;
	s.spaces
		.iter_mut()
		.find(|sp| sp.id == ticket.source.id)
		.unwrap()
		.key = webdata::space_key();
	assert!(shelf.migrate(&mut s, &ticket, &origin).is_err());
	assert_eq!(s.pane_space(pane), Some(ticket.source.id));
	assert!(!shelf.path.exists());
}

#[test]
fn pinned_sftp_and_its_split_cannot_be_imported_as_a_terminal() {
	let (_root, shelf, mut s, _, pane) = script_retained();
	let (ticket, origin) = shelf.legacy(&s).unwrap().0.remove(0);
	let browser = s.new_mint_sftp(crate::session::file::Where::Beside);
	assert!(shelf.migrate(&mut s, &ticket, &origin).is_err());
	assert!(shelf.legacy(&s).unwrap().0.is_empty());
	assert!(s.move_pane_to_new_tab(browser));
	let rows = shelf.legacy(&s).unwrap().0;
	assert_eq!(rows.len(), 1);
	assert_eq!(rows[0].0.pane, pane);
	shelf.migrate(&mut s, &rows[0].0, &rows[0].1).unwrap();
	assert_eq!(s.pane_space(browser), Some(ticket.source.id));
	assert!(s.pane(browser).unwrap().is_mint_sftp());
}

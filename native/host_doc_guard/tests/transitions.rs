use narwhal_host_doc_guard::*;

const ACTIONS: [Action; 4] = [Action::Close, Action::Open, Action::New, Action::Exit];

fn dirty() -> Guard {
    let mut guard = Guard::default();
    guard.edited().unwrap();
    guard
}

fn prompt(effect: Effect) {
    assert_eq!(
        effect,
        Effect::Prompt(Prompt {
            title: "Narwhal 3D",
            text: "Save changes to Untitled?".into(),
            detail: "Your changes will be lost if you don't save them.",
            buttons: ["Save", "Don't Save", "Cancel"],
        })
    );
}

fn save(effect: Effect) -> SaveTicket {
    match effect {
        Effect::Save(ticket) => ticket,
        other => panic!("expected Save, got {other:?}"),
    }
}

#[test]
fn clean_requests_proceed_and_leave_no_pending_action() {
    for action in ACTIONS {
        let mut guard = Guard::default();
        assert_eq!(guard.counters(), (0, 0));
        assert!(!guard.is_dirty());
        assert_eq!(
            guard.request(action, "Untitled"),
            Ok(Effect::Proceed(action))
        );
        assert_eq!(guard.cancel(), Effect::None);
        assert_eq!(guard.answer(Answer::Yes), Err(Error::NoPrompt));
    }
}

#[test]
fn exact_prompt_and_explicit_discard_for_every_action() {
    for action in ACTIONS {
        let mut guard = dirty();
        prompt(guard.request(action, "Untitled").unwrap());
        assert_eq!(guard.request(Action::Exit, "other"), Err(Error::Busy));
        assert_eq!(guard.begin_save(), Err(Error::Busy));
        assert_eq!(guard.answer(Answer::No), Ok(Effect::Proceed(action)));
        assert!(guard.is_dirty()); // Permission to discard is not a saved document.
        assert_eq!(guard.cancel(), Effect::None);
    }
    assert_eq!(
        Prompt::for_document("a 'quoted' λ.narwhal").text,
        "Save changes to a 'quoted' λ.narwhal?"
    );
}

#[test]
fn cancel_vetoes_every_action() {
    for action in ACTIONS {
        for use_answer in [false, true] {
            let mut guard = dirty();
            prompt(guard.request(action, "Untitled").unwrap());
            let effect = if use_answer {
                guard.answer(Answer::Cancel).unwrap()
            } else {
                guard.cancel()
            };
            assert_eq!(effect, Effect::Veto(action));
            assert!(guard.is_dirty());
            assert_eq!(guard.cancel(), Effect::None);
            assert_eq!(guard.answer(Answer::No), Err(Error::NoPrompt));
        }
    }
}

#[test]
fn successful_save_allows_every_action() {
    for action in ACTIONS {
        let mut guard = dirty();
        prompt(guard.request(action, "Untitled").unwrap());
        let ticket = save(guard.answer(Answer::Yes).unwrap());
        assert_eq!(ticket.edit_counter(), 1);
        assert_eq!(guard.answer(Answer::No), Err(Error::NoPrompt));
        assert_eq!(guard.begin_save(), Err(Error::Busy));
        assert_eq!(guard.request(action, "Untitled"), Err(Error::Busy));
        assert_eq!(
            guard.finish_save(ticket, SaveResult::Succeeded),
            Ok(Effect::Proceed(action))
        );
        assert!(!guard.is_dirty());
        assert_eq!(guard.counters(), (1, 1));
        assert_eq!(
            guard.finish_save(ticket, SaveResult::Succeeded),
            Err(Error::StaleSave)
        );
    }
}

#[test]
fn failed_or_cancelled_save_vetoes_every_action() {
    for action in ACTIONS {
        for result in [SaveResult::Failed, SaveResult::Cancelled] {
            let mut guard = dirty();
            guard.request(action, "Untitled").unwrap();
            let ticket = save(guard.answer(Answer::Yes).unwrap());
            assert_eq!(guard.finish_save(ticket, result), Ok(Effect::Veto(action)));
            assert_eq!(guard.counters(), (1, 0));
            assert!(guard.is_dirty());
            prompt(guard.request(action, "Untitled").unwrap());
        }
    }
}

#[test]
fn mid_save_edits_remain_dirty_and_require_fresh_approval() {
    for action in ACTIONS {
        let mut guard = dirty();
        guard.request(action, "Untitled").unwrap();
        let ticket = save(guard.answer(Answer::Yes).unwrap());
        guard.edited().unwrap();
        guard.edited().unwrap();
        prompt(guard.finish_save(ticket, SaveResult::Succeeded).unwrap());
        assert_eq!(guard.counters(), (3, 1));
        assert!(guard.is_dirty());
        let next = save(guard.answer(Answer::Yes).unwrap());
        assert_ne!(next, ticket);
        assert_eq!(
            guard.finish_save(ticket, SaveResult::Succeeded),
            Err(Error::StaleSave)
        );
        assert_eq!(
            guard.finish_save(next, SaveResult::Succeeded),
            Ok(Effect::Proceed(action))
        );
        assert_eq!(guard.counters(), (3, 3));
    }
}

#[test]
fn edits_while_prompted_invalidate_both_save_and_discard_approval() {
    for action in ACTIONS {
        for answer in [Answer::Yes, Answer::No] {
            let mut guard = dirty();
            guard.request(action, "Untitled").unwrap();
            guard.edited().unwrap();
            prompt(guard.answer(answer).unwrap());
            assert_eq!(guard.counters(), (2, 0));
            assert_eq!(guard.cancel(), Effect::Veto(action));
        }
    }
}

#[test]
fn ordinary_save_tracks_only_its_snapshot() {
    for newer_edit in [false, true] {
        for result in [
            SaveResult::Succeeded,
            SaveResult::Failed,
            SaveResult::Cancelled,
        ] {
            let mut guard = dirty();
            let ticket = guard.begin_save().unwrap();
            assert_eq!(guard.begin_save(), Err(Error::Busy));
            if newer_edit {
                guard.edited().unwrap();
            }
            assert_eq!(guard.finish_save(ticket, result), Ok(Effect::None));
            assert_eq!(
                guard.counters(),
                (
                    if newer_edit { 2 } else { 1 },
                    if result == SaveResult::Succeeded {
                        1
                    } else {
                        0
                    }
                )
            );
            assert_eq!(
                guard.is_dirty(),
                newer_edit || result != SaveResult::Succeeded
            );
        }
    }
}

#[test]
fn requests_wait_for_ordinary_save_then_settle_or_veto() {
    for action in ACTIONS {
        for result in [
            SaveResult::Succeeded,
            SaveResult::Failed,
            SaveResult::Cancelled,
        ] {
            for newer_edit in [false, true] {
                let mut guard = dirty();
                let ticket = guard.begin_save().unwrap();
                assert_eq!(
                    guard.request(action, "Untitled"),
                    Ok(Effect::WaitForSave(ticket))
                );
                assert_eq!(guard.answer(Answer::No), Err(Error::NoPrompt));
                if newer_edit {
                    guard.edited().unwrap();
                }
                let effect = guard.finish_save(ticket, result).unwrap();
                if result != SaveResult::Succeeded {
                    assert_eq!(effect, Effect::Veto(action));
                } else if newer_edit {
                    prompt(effect);
                } else {
                    assert_eq!(effect, Effect::Proceed(action));
                }
            }
        }
    }
}

#[test]
fn cancelling_during_any_save_never_resumes_action() {
    for action in ACTIONS {
        for ordinary in [false, true] {
            let mut guard = dirty();
            let ticket = if ordinary {
                let ticket = guard.begin_save().unwrap();
                guard.request(action, "Untitled").unwrap();
                ticket
            } else {
                guard.request(action, "Untitled").unwrap();
                save(guard.answer(Answer::Yes).unwrap())
            };
            assert_eq!(guard.cancel(), Effect::Veto(action));
            assert_eq!(guard.cancel(), Effect::None);
            assert_eq!(
                guard.finish_save(ticket, SaveResult::Succeeded),
                Ok(Effect::None)
            );
            assert!(!guard.is_dirty());
        }
    }
}

#[test]
fn stale_completion_cannot_clear_a_new_save_or_authorize_an_action() {
    let mut guard = dirty();
    let first = guard.begin_save().unwrap();
    guard.finish_save(first, SaveResult::Failed).unwrap();
    let second = guard.begin_save().unwrap();
    assert_eq!(first.edit_counter(), second.edit_counter());
    assert_ne!(first, second);
    assert_eq!(
        guard.finish_save(first, SaveResult::Succeeded),
        Err(Error::StaleSave)
    );
    assert!(guard.is_dirty());
    assert_eq!(
        guard.request(Action::Exit, "Untitled"),
        Ok(Effect::WaitForSave(second))
    );
    assert_eq!(
        guard.finish_save(second, SaveResult::Failed),
        Ok(Effect::Veto(Action::Exit))
    );
}

use super::*;

#[test]
fn previews_survive_background_updates_and_earlier_action_acknowledgements() {
    use nsh_core::element::reactive::{Runtime, create_root};
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, (state, pending)) = create_root(|| {
        let state = signal_with(Arc::new(State::default()), SignalEquals::Never);
        (state, preview(state))
    });
    pending.set(Some((1, "first")));
    pending.set(Some((2, "second")));
    state.update(|snapshot| Arc::make_mut(snapshot).error = Some("background".into()));
    assert_eq!(pending.get_untracked(), Some((2, "second")));
    state.update(|snapshot| Arc::make_mut(snapshot).action_sequence = 1);
    assert_eq!(pending.get_untracked(), Some((2, "second")));
    state.update(|snapshot| Arc::make_mut(snapshot).action_sequence = 3);
    assert_eq!(pending.get_untracked(), None);
    owner.dispose();
}

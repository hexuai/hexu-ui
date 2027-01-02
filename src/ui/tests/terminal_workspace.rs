//! New workspace > Terminal: a workspace without an agent.

use super::last_picks::App;
use super::*;
use crate::client::UiCommand;
use crate::protocol::TerminalLaunch;

fn type_and_send(app: &mut App, text: &str) -> TerminalLaunch {
    for _ in 0..4 {
        run_pass(&app.ctx, &mut app.state, vec![]);
    }
    run_pass(&app.ctx, &mut app.state, vec![egui::Event::Text(text.into())]);
    run_pass(&app.ctx, &mut app.state, key_press(Key::Enter));
    let mut launched = std::iter::from_fn(|| app.sent.try_recv().ok()).filter_map(|command| match command {
        UiCommand::CreateTerminalWorkspace { params, launch } => {
            assert!(params.agent.is_none());
            Some(launch)
        }
        UiCommand::CreateWorkspace(_) => panic!("started an agent"),
        _ => None,
    });
    launched.next().expect("a terminal workspace")
}

#[test]
fn the_launch_menu_opens_a_terminal_in_place_of_a_chat() {
    let mut app = App::new(false);
    app.ctx.enable_accesskit();
    app.pick("Chat", "Terminal");
    // A path is no slash command, so Enter runs it instead of choosing from a list.
    assert_eq!(type_and_send(&mut app, "/bin/ls"), TerminalLaunch::Input("/bin/ls\r".into()));
}

#[test]
fn the_launch_menu_starts_an_agent_in_a_terminal() {
    let mut app = App::new(false);
    app.ctx.enable_accesskit();
    app.pick("Chat", "OpenCode");
    let want = TerminalLaunch::Program {
        name: "OpenCode".into(),
        command: "opencode".into(),
        args: vec!["--prompt=fix it".into()],
    };
    assert_eq!(type_and_send(&mut app, "fix it"), want);
}

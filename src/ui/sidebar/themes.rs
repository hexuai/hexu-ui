//! The theme menu of the sidebar. It shares the command palette's search and temporary theme.
use crate::state::AppState;
use crate::theme::{Palette, ui_row};
use crate::theme_list::ThemeChoice;
use crate::ui::command_center::matching_themes;
use crate::ui::theme_rows::{Pointed, theme_menu};
use egui::{Pos2, Rect, Response, Ui};
use std::time::Duration;

/// The left-click menu has its own ID so the right-click menu can use egui's default.
fn popup_id(button: &Response) -> egui::Id {
    button.id.with("themes")
}

pub(super) fn show(button: &Response, right: f32, state: &mut AppState, p: &Palette) {
    let ctx = &button.ctx;
    let id = popup_id(button);
    let open = egui::Popup::is_id_open(ctx, id);
    let mut pointed = Pointed::default();
    if open || button.clicked() {
        let screen = ctx.viewport_rect();
        let style = ctx.global_style();
        let placement = id.with("placement");
        // Keep the rows under the pointer when a preview moves the footer or restyles the menu.
        let (anchor, margin) = ctx.data_mut(|data| {
            let (_, anchor, margin) = data.get_temp::<(Rect, Pos2, egui::Margin)>(placement)
                .filter(|(previous, ..)| open && *previous == screen)
                .unwrap_or_else(|| {
                    let geometry = (screen, Pos2::new(right, button.rect.top()), style.spacing.menu_margin);
                    data.insert_temp(placement, geometry);
                    geometry
                });
            (anchor, margin)
        });
        egui::Popup::menu(button)
            .id(id)
            .anchor(anchor)
            .align(egui::RectAlign::TOP_END)
            .align_alternatives(&[])
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .frame(egui::Frame::popup(&style).inner_margin(margin))
            .gap(4.0)
            .show(|ui| {
                ui.set_width(ui_row(244.0).min((screen.width() - 28.0).max(0.0)));
                ui.set_max_height((anchor.y - screen.top() - 24.0).max(80.0));
                ui.spacing_mut().item_spacing.y = 0.0;
                pointed = menu(ui, state, p);
            });
    }

    let Pointed { picked, hovered, focused } = pointed;
    if let Some(choice) = picked {
        match choice {
            ThemeChoice::Builtin(kind) => state.set_theme(ctx, kind),
            ThemeChoice::Plugin(id) => state.set_plugin_theme(ctx, id),
        }
    } else if !state.command_center.open {
        if !egui::Popup::is_id_open(ctx, id) {
            state.restore_theme_preview(ctx);
            return;
        }
        // Let the pointer cross several rows without triggering a theme change for each.
        if hovered.is_some() && ctx.input(|i| i.pointer.time_since_last_movement()) < 0.14 {
            ctx.request_repaint_after(Duration::from_millis(140));
            return;
        }
        match hovered.or(focused) {
            Some(ThemeChoice::Builtin(kind)) => state.preview_theme(ctx, kind),
            Some(ThemeChoice::Plugin(id)) => state.preview_plugin_theme(ctx, id),
            None => state.restore_theme_preview(ctx),
        }
    }
}

fn menu(ui: &mut Ui, state: &AppState, p: &Palette) -> Pointed {
    let find = |query: &str| matching_themes(state.plugin_themes(), query, |_| true);
    theme_menu(ui, p, find, |theme| state.uses_theme(theme), || state.auto_palettes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeKind;
    use egui::{Key, Modifiers, Sense, Vec2};

    struct Menu {
        ctx: egui::Context,
        state: AppState,
        size: Vec2,
        time: f64,
    }

    impl Menu {
        /// The menu, open in a window of `size`, with `plugins` themes of a plugin.
        fn open(size: Vec2, plugins: usize) -> Self {
            let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
            if plugins > 0 {
                let themes: Vec<_> = (0..plugins)
                    .map(|i| serde_json::json!({ "id": format!("t{i}"), "name": format!("Extra {i}"), "appearance": "dark" }))
                    .collect();
                state.config.experimental_aot_plugins = true;
                state.aot_plugins.show_output("extra-themes", serde_json::json!({ "themes": themes }));
            }
            let mut menu = Self { ctx, state, size, time: 0.0 };
            // A menu knows by the passes since the last one that it has just opened.
            for _ in 0..4 {
                menu.frame(0.1, vec![], None);
            }
            menu.frame(0.1, vec![], Some(true));
            menu.frame(0.1, vec![], None);
            menu
        }

        fn frame(&mut self, wait: f64, events: Vec<egui::Event>, open: Option<bool>) -> Vec<(String, Rect, Rect)> {
            self.time += wait;
            let input = egui::RawInput {
                time: Some(self.time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                events,
                ..Default::default()
            };
            let (state, size) = (&mut self.state, self.size);
            let saved = state.config.theme;
            let mut output = self.ctx.run_ui(input, |ui| {
                let rect = Rect::from_center_size(Pos2::new(280.0, size.y - 50.0), Vec2::splat(24.0));
                // Panels behind the menu that egui's own arrow keys could reach.
                for y in (0..size.y as i32).step_by(10) {
                    let behind = Rect::from_min_size(Pos2::new(60.0, y as f32), Vec2::new(200.0, 8.0));
                    ui.interact(behind, ui.scope_id().with(y), Sense::click());
                }
                let button = ui.interact(rect, ui.scope_id().with("theme"), Sense::click());
                let id = popup_id(&button);
                match open {
                    Some(true) => egui::Popup::open_id(ui.ctx(), id),
                    Some(false) => egui::Popup::close_id(ui.ctx(), id),
                    None => {}
                }
                let p = state.palette;
                show(&button, rect.right(), state, &p);
            });
            output.textures_delta.clear();
            assert_eq!(state.theme, state.config.theme);
            if state.command_center.preview_theme.is_some() {
                assert_eq!(state.config.theme, saved, "a preview is not saved");
            }
            output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => {
                        Some((text.galley.text().to_owned(), text.visual_bounding_rect(), shape.clip_rect))
                    }
                    _ => None,
                })
                .collect()
        }

        fn press(&mut self, key: Key) -> Vec<(String, Rect, Rect)> {
            let event = |pressed| egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            self.frame(0.1, vec![event(true), event(false)], None);
            // The list scrolls to the row over some frames.
            for _ in 0..12 {
                self.frame(0.1, vec![], None);
            }
            self.frame(0.1, vec![], None)
        }

        fn preview(&self) -> Option<ThemeChoice> {
            self.state.command_center.preview_theme.clone()
        }
    }

    const ROOMY: Vec2 = Vec2::new(720.0, 700.0);

    #[test]
    fn hovering_previews_after_a_pause_and_closing_restores_the_saved_theme() {
        let mut menu = Menu::open(ROOMY, 0);
        let texts = menu.frame(0.1, vec![], None);
        let at = texts.iter().find(|(text, ..)| text == "Afterburner").expect("Afterburner in theme menu").1.center();
        menu.frame(0.1, vec![egui::Event::PointerMoved(at)], None);
        assert_eq!(menu.preview(), None);
        menu.frame(0.2, vec![], None);
        assert_eq!(menu.preview(), Some(ThemeChoice::Builtin(ThemeKind::Afterburner)));
        menu.frame(0.1, vec![], Some(false));
        assert_eq!(menu.preview(), None);
    }

    #[test]
    fn hovering_scrolled_retro_rows_previews_in_the_app_and_restores_the_saved_theme() {
        use egui::{Event, PointerButton};

        for animate in [true, false] {
            for kind in [
                ThemeKind::Windows2000, ThemeKind::WinXp, ThemeKind::MacOs9,
                ThemeKind::NextStep, ThemeKind::Kde2, ThemeKind::Cde, ThemeKind::BeOs, ThemeKind::VistaAero, ThemeKind::LiquidGlass,
            ] {
                let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
                state.config.animate_interface = animate;
                state.config.animation_effects.theme_transition = true;
                state.sync_theme(&ctx);
                let saved = state.palette;
                let expected = Palette::for_theme(kind);
                let mut time = 0.0;
                let mut frame = |state: &mut AppState, wait, events| {
                    time += wait;
                    let input = egui::RawInput {
                        time: Some(time),
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, ROOMY)),
                        events,
                        ..Default::default()
                    };
                    let mut output = ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
                    output.textures_delta.clear();
                    output
                };
                ctx.enable_accesskit();
                let out = frame(&mut state, 0.1, vec![]);
                let button = out.platform_output.accesskit_update.unwrap().nodes.iter()
                    .find_map(|(_, node)| node.label().filter(|label| label.starts_with("Theme")).and_then(|_| node.bounds()))
                    .expect("sidebar theme button");
                let pos = Pos2::new((button.x0 + button.x1) as f32 * 0.5, (button.y0 + button.y1) as f32 * 0.5);
                ctx.disable_accesskit();
                frame(&mut state, 0.1, vec![Event::PointerMoved(pos)]);
                for pressed in [true, false] {
                    frame(&mut state, 0.05, vec![Event::PointerButton {
                        pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
                    }]);
                }
                let mut out = frame(&mut state, 0.1, vec![]);
                assert!(egui::Popup::is_any_open(&ctx));
                let row = |out: &egui::FullOutput, name: &str| {
                    out.shapes.iter().find_map(|shape| {
                        let egui::Shape::Text(text) = &shape.shape else { return None };
                        let rect = text.visual_bounding_rect();
                        (text.galley.text() == name && shape.clip_rect.contains_rect(rect)).then_some(rect.center())
                    })
                };
                if kind != ThemeKind::LiquidGlass {
                    assert!(row(&out, kind.name()).is_none(), "{kind:?} should start below the fold");
                }
                let scroll_at = row(&out, "Zinc").expect("visible row in the theme list");
                frame(&mut state, 0.01, vec![Event::PointerMoved(scroll_at)]);
                frame(&mut state, 0.01, vec![Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, if kind == ThemeKind::LiquidGlass { 2000.0 } else { -2000.0 }),
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                }]);
                frame(&mut state, 0.01, vec![Event::PointerGone]);
                for _ in 0..12 {
                    out = frame(&mut state, 0.03, vec![]);
                }
                let at = row(&out, kind.name()).unwrap_or_else(|| panic!("{kind:?} after scrolling"));
                frame(&mut state, 0.01, vec![Event::PointerMoved(at)]);
                assert_eq!(state.palette, saved, "{kind:?} before dwell");
                assert_eq!(crate::motion::effect(crate::motion::Effect::ThemeTransition), animate);
                frame(&mut state, 0.15, vec![]);
                for _ in 0..4 {
                    out = frame(&mut state, 0.05, vec![]);
                    assert_eq!(state.palette, expected, "{kind:?} while hovering");
                    assert!(egui::Popup::is_any_open(&ctx), "{kind:?} closed the menu");
                }
                assert_eq!(state.config.theme, ThemeKind::HexuDark);
                assert_eq!(state.command_center.preview_theme, Some(ThemeChoice::Builtin(kind)));
                let rendered = row(&out, kind.name()).expect("previewed row remains in view");
                assert!((rendered.y - at.y).abs() < 8.0, "{kind:?} shifted the hovered row");
                assert!(out.shapes.iter().any(|shape| {
                    matches!(&shape.shape, egui::Shape::Text(text)
                        if text.galley.text() == kind.name() && text.fallback_color == expected.foreground)
                }), "{kind:?} painted with the preview palette");
                let shell_is_visible = if let Some(glass) = expected.glass {
                    let backdrop = crate::ui::glass::cached_backdrop_mesh(ctx.viewport_rect(), glass);
                    out.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Mesh(mesh) if *mesh == backdrop))
                } else {
                    out.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Rect(rect)
                        if rect.fill == expected.surface_sidebar && rect.rect.area() > 50_000.0))
                };
                assert!(shell_is_visible, "{kind:?} painted the app shell before a click");
                if animate {
                    assert!(crate::pane::paints_whole());
                }
                frame(&mut state, 0.05, vec![Event::PointerMoved(Pos2::new(680.0, 350.0))]);
                frame(&mut state, 0.05, vec![]);
                assert_eq!(state.palette, saved, "{kind:?} after leaving the row");
                frame(&mut state, 0.01, vec![Event::PointerMoved(at)]);
                frame(&mut state, 0.15, vec![]);
                frame(&mut state, 0.05, vec![]);
                assert_eq!(state.palette, expected, "{kind:?} after reentering the row");
                frame(&mut state, 0.05, crate::ui::tests::key_press(Key::Escape));
                frame(&mut state, 0.05, vec![]);
                assert!(!egui::Popup::is_any_open(&ctx));
                assert_eq!(state.palette, saved, "{kind:?} after closing");
                assert_eq!(state.command_center.preview_theme, None);
            }
        }
    }

    #[test]
    fn the_arrow_keys_reach_every_theme_in_every_group_and_scroll_to_it() {
        for size in [ROOMY, Vec2::new(640.0, 300.0)] {
            let mut menu = Menu::open(size, 13);
            let order: Vec<_> = crate::theme_list::sections(menu.state.plugin_themes())
                .into_iter()
                .flat_map(|(_, themes)| themes)
                .map(|theme| (theme.choice(), theme.name().to_owned()))
                .collect();
            assert!(order.len() >= 30, "{}", order.len());
            let check = |menu: &Menu, texts: &[(String, Rect, Rect)], (choice, name): &(ThemeChoice, String)| {
                assert_eq!(menu.preview().as_ref(), Some(choice));
                // A heading can have the name of a theme.
                let in_view = texts.iter().any(|(text, at, clip)| {
                    text == name && clip.contains_rect(*at) && clip.top() >= 0.0 && clip.bottom() <= size.y
                });
                assert!(in_view, "{name} is not in view: {texts:?}");
            };
            for theme in &order {
                let texts = menu.press(Key::ArrowDown);
                check(&menu, &texts, theme);
            }
            menu.press(Key::ArrowDown);
            assert_eq!(menu.preview().as_ref(), order.last().map(|(choice, _)| choice), "the end of the list");
            for theme in order.iter().rev().skip(1) {
                let texts = menu.press(Key::ArrowUp);
                check(&menu, &texts, theme);
            }
            menu.press(Key::ArrowUp);
            assert_eq!(menu.preview(), None, "back in the filter");
        }
    }

    #[test]
    fn typing_filters_enter_saves_and_escape_restores() {
        let mut menu = Menu::open(ROOMY, 0);
        let headings = |texts: &[(String, Rect, Rect)]| {
            let labels = crate::theme_list::ThemeGroup::ALL.map(|group| group.label());
            // "Light" is also the name of a theme.
            texts.iter().filter(|(text, ..)| labels[1..].contains(&text.as_str())).count()
        };
        assert!(headings(&menu.frame(0.1, vec![], None)) > 1, "Dark and Retro");
        menu.frame(0.1, vec![egui::Event::Text("windows".into())], None);
        let texts = menu.frame(0.1, vec![], None);
        assert_eq!(headings(&texts), 1);
        assert!(texts.iter().any(|(text, ..)| text == "Windows XP") && !texts.iter().any(|(text, ..)| text == "Zinc"));
        menu.press(Key::ArrowDown);
        assert!(matches!(menu.preview(), Some(ThemeChoice::Builtin(_))));
        menu.press(Key::Escape);
        assert_eq!((menu.preview(), menu.state.theme), (None, ThemeKind::HexuDark));
        assert!(!egui::Popup::is_any_open(&menu.ctx));

        let mut menu = Menu::open(ROOMY, 0);
        menu.frame(0.1, vec![egui::Event::Text("zinc".into())], None);
        menu.press(Key::Enter);
        assert_eq!((menu.preview(), menu.state.config.theme), (None, ThemeKind::Zinc));
        assert!(!egui::Popup::is_any_open(&menu.ctx));
    }

    #[test]
    fn the_menu_opens_at_the_saved_theme_and_a_click_saves_another() {
        let mut menu = Menu::open(Vec2::new(640.0, 300.0), 13);
        menu.frame(0.1, vec![], Some(false));
        for _ in 0..4 {
            menu.frame(0.1, vec![], None);
        }
        menu.state.set_theme(&menu.ctx.clone(), ThemeKind::MacOs9);
        menu.frame(0.1, vec![], Some(true));
        let mut texts = Vec::new();
        for _ in 0..14 {
            texts = menu.frame(0.1, vec![], None);
        }
        let find = |name: &str| texts.iter().find(|(text, _, clip)| text == name && clip.height() > 0.0).map(|(_, at, _)| *at);
        assert!(find("Mac OS 9").is_some(), "{texts:?}");
        let at = find("Windows XP").expect("the row above").center();
        menu.frame(0.1, vec![egui::Event::PointerMoved(at)], None);
        for pressed in [true, false] {
            let button = egui::PointerButton::Primary;
            menu.frame(0.05, vec![egui::Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE }], None);
        }
        assert_eq!(menu.state.config.theme, ThemeKind::WinXp);
    }

    #[test]
    fn a_plugin_theme_named_like_a_built_in_one_is_marked_and_saves_itself() {
        let twin = serde_json::json!({ "themes": [{ "id": "twin", "name": "Zinc", "appearance": "dark" }] });
        for (downs, plugin) in [(1, false), (2, true)] {
            let mut menu = Menu::open(ROOMY, 1);
            menu.state.aot_plugins.show_output("extra-themes", twin.clone());
            menu.frame(0.1, vec![egui::Event::Text("zinc".into())], None);
            let texts = menu.frame(0.1, vec![], None);
            let marks = |label: &str| texts.iter().filter(|(text, ..)| text == label).count();
            assert_eq!((marks("Zinc"), marks("Plugin")), (2, 1), "{texts:?}");
            for _ in 0..downs {
                menu.press(Key::ArrowDown);
            }
            menu.press(Key::Enter);
            assert_eq!(menu.state.shows_plugin_theme("twin"), plugin);
            assert_eq!(menu.state.shows_theme(ThemeKind::Zinc), !plugin);
        }
    }

    #[test]
    fn rows_and_their_state_are_spoken() {
        let mut menu = Menu::open(ROOMY, 0);
        menu.ctx.enable_accesskit();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, ROOMY)),
            time: Some(menu.time + 0.1),
            ..Default::default()
        };
        let state = &mut menu.state;
        let mut out = menu.ctx.run_ui(input, |ui| {
            let p = state.palette;
            super::menu(ui, state, &p);
        });
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.take().expect("accessible names").nodes;
        for kind in ThemeKind::ALL {
            let node = nodes.iter().map(|(_, node)| node).find(|node| {
                node.label() == Some(kind.name()) && node.role() == egui::accesskit::Role::RadioButton
            });
            let toggled = node.unwrap_or_else(|| panic!("{kind:?} has no name")).toggled();
            assert_eq!(toggled == Some(egui::accesskit::Toggled::True), kind == ThemeKind::HexuDark, "{kind:?}");
        }
    }
}

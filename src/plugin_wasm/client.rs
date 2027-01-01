use super::*;
use crate::plugin_aot::{AotPluginCommand, AotPluginOutput, PluginEffect};
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;

// Full settings snapshots and multiline edits execute on the background
// plugin thread. Keep the smaller preview budget for screen-only clients.
const SETTINGS_FUEL: u64 = 12_000_000;
const SETTINGS_FUEL_PER_BYTE: u64 = 1024;

/// Never pass the client's workspace, agent list, other
/// plugins' settings or draft to an untrusted module.
pub(crate) struct Client {
    guest: Guest,
    aliases: bool,
    pending: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    #[serde(rename = "gen")]
    generation: u64,
    screens: [Screen; 1],
    #[serde(default)]
    commands: Vec<AotPluginCommand>,
    #[serde(default)]
    effects: Vec<PluginEffect>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Screen {
    id: String,
    title: String,
    tree: Value,
}

impl Client {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn load(id: &str, path: &Path) -> Result<Self, String> {
        Self::from_bytes(id, &read_module(path)?)
    }

    pub(crate) fn from_bytes(id: &str, bytes: &[u8]) -> Result<Self, String> {
        Ok(Self {
            guest: Guest::load(bytes)?,
            aliases: crate::plugins::canonical_plugin_id(id) == "alias",
            pending: None,
        })
    }

    pub(crate) fn eval(&mut self, input: &str) -> Result<AotPluginOutput, String> {
        let snapshot: Value = serde_json::from_str(input).map_err(|e| e.to_string())?;
        let event = &snapshot["event"];
        let mut request = json!({});
        if !event.is_null() {
            request["event"] = event.clone();
        }
        if self.aliases {
            request["interactive"] = true.into();
            request["aliases"] = snapshot
                .pointer("/settings/aliases/aliases")
                .cloned()
                .unwrap_or(json!({}));
            request["revision"] = snapshot["settingsRevisions"]["aliases"].clone();
            request["agentId"] = snapshot["agentId"].clone();
            // Saved values already arrive with the settings snapshot. Do not
            // duplicate a whole map in the bounded input.
            if let Some(answers) = snapshot["answers"].as_array() {
                request["answers"] = answers.iter().map(|answer|json!({
                    "call":answer["call"], "error":answer["error"],
                    "output":{"status":answer["output"]["status"],"error":answer["output"]["error"]}
                })).collect::<Vec<_>>().into();
            }
        }
        let bytes = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
        let budget = if self.aliases {
            SETTINGS_FUEL + bytes.len().min(MESSAGE_BYTES) as u64 * SETTINGS_FUEL_PER_BYTE
        } else {
            FUEL
        };
        let reply = self.guest.call(&bytes, budget)?;
        let Reply {
            generation,
            screens: [screen],
            commands,
            effects,
        } = serde_json::from_slice(reply).map_err(|e| format!("Invalid Wasm reply: {e}"))?;
        if screen.id.is_empty() || !valid_node(&screen.tree, 0, &mut 128) {
            return Err("Unsupported or oversized screen".into());
        }
        if !self.aliases && (!commands.is_empty() || !effects.is_empty()) {
            return Err("Unexpected Wasm contributions".into());
        }
        let mut names = std::collections::BTreeSet::new();
        for cmd in &commands {
            let name = cmd.id.strip_prefix('/').ok_or("Expected slash command")?;
            if !names.insert(name)
                || cmd.title.trim().is_empty()
                || if name == "alias" {
                    cmd.context != "workspace"
                } else {
                    cmd.context != "agent"
                        || crate::plugins::validate_alias_name(name).is_err()
                        || !request["aliases"].get(name).is_some_and(Value::is_string)
                }
            {
                return Err("Invalid Wasm command".into());
            }
        }
        self.authorize(&request, &effects, &screen.id)?;
        // Deserialize native UI types only after bounding the complete tree.
        serde_json::from_value::<AotPluginOutput>(json!({
            "gen":generation,"screens":[{"id":screen.id,"title":screen.title,"tree":screen.tree}]
        }))
        .map(|mut output| {
            output.commands = commands;
            output.effects = effects;
            output
        })
        .map_err(|e| e.to_string())
    }

    fn authorize(
        &mut self,
        request: &Value,
        effects: &[PluginEffect],
        screen: &str,
    ) -> Result<(), String> {
        let event = &request["event"];
        let id = event["id"].as_str().unwrap_or_default();
        let kind = event["kind"].as_str().unwrap_or_default();
        let manage = matches!(kind, "act" | "command") && id == "/alias";
        let press = kind == "press";
        let call = event["call"]
            .as_u64()
            .filter(|_| matches!(kind, "describe" | "act"));
        let replied = request["answers"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v["call"] == 1));
        let mut action = false;
        let mut pending = self.pending;
        for effect in effects {
            match effect {
                PluginEffect::Toast { .. }
                    if !kind.is_empty()
                        || request["answers"].as_array().is_some_and(|a| !a.is_empty()) =>
                {
                    continue;
                }
                PluginEffect::Answer { call: n, .. } if Some(*n) == call => continue,
                PluginEffect::Answer { call: n, .. } if replied && Some(*n) == pending => {
                    pending = None;
                    continue;
                }
                PluginEffect::OpenScreen { screen_id } if manage && screen_id == screen => {}
                PluginEffect::Copy { .. } if press => {}
                PluginEffect::Rpc {
                    method,
                    input,
                    call: Some(1),
                } if (manage || press)
                    && method == "settings.aliases.write"
                    && input["revision"].is_string()
                    && input["revision"] == request["revision"]
                    && input["values"]["aliases"].is_object() =>
                {
                    if let Some(call) = call {
                        pending = Some(call);
                    }
                }
                PluginEffect::SendMessage {
                    agent_id,
                    text,
                    call: 2,
                } if kind == "command"
                    && !manage
                    && !text.trim().is_empty()
                    && request["agentId"] == *agent_id
                    && id.strip_prefix('/').is_some_and(|name| {
                        request["aliases"].get(name).is_some_and(Value::is_string)
                    }) => {}
                _ => return Err("Forbidden Wasm effect".into()),
            }
            if action {
                return Err("Multiple Wasm actions".into());
            }
            action = true;
        }
        self.pending = pending;
        Ok(())
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::plugin_wasm::tests::measure;
    fn fixture() -> (std::path::PathBuf, Value) {
        let path = std::env::var_os("HEXU_WASM_ALIAS").expect("set HEXU_WASM_ALIAS");
        let root = json!({"agentId":"agent","settings":{"aliases":{"aliases":{"gm":"good morning","a":"/gm {args}"}}},
            "settingsRevisions":{"aliases":"r1"},"answers":[]});
        (path.into(), root)
    }
    #[test]
    #[ignore = "requires HEXU_WASM_ALIAS"]
    fn alias_client() {
        let (path, mut root) = fixture();
        let mut client = Client::load("paseo-alias", &path).unwrap();
        let out = client.eval(&root.to_string()).unwrap();
        assert_eq!(
            out.commands
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            ["/alias", "/a", "/gm"]
        );
        assert_eq!(out.screens[0].id, "aliases");
        let mut event = |event: Value| {
            root["event"] = event;
            client.eval(&root.to_string()).unwrap()
        };
        let sent = event(json!({"kind":"command","id":"/a","value":"all"}));
        assert!(
            matches!(&sent.effects[..],[PluginEffect::SendMessage{agent_id,text,..}] if agent_id=="agent" && text=="good morning all")
        );
        let list = event(json!({"kind":"command","id":"/alias","value":"list"}));
        assert!(matches!(
            &list.effects[..],
            [PluginEffect::OpenScreen { .. }]
        ));
        let ctx = egui::Context::default();
        let palette = Palette::for_theme(ThemeKind::default());
        let mut clicked = None;
        let mut paint = |events| {
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(480., 640.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        if let Some(e) = render_plugin_ui_tree(ui, &palette, &out.screens[0].tree) {
                            clicked = Some(e);
                        }
                    });
                },
            );
            frame.textures_delta.clear();
            frame
        };
        let pos = crate::plugin_wasm::tests::locate(&paint(vec![]), "New alias");
        for pressed in [true, false] {
            let _ = paint(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ]);
        }
        let Some(PluginUiEvent::Press(id)) = clicked else {
            panic!("new alias button");
        };
        assert_eq!(id, "new");
        event(json!({"kind":"press","id":id}));
        event(json!({"kind":"input","id":"name","value":"rev"}));
        event(json!({"kind":"input","id":"body","value":"Review\n{args}"}));
        let saved = event(json!({"kind":"press","id":"save"}));
        assert!(
            matches!(&saved.effects[..],[PluginEffect::Rpc{input,..}] if input["values"]["aliases"]["rev"]=="Review\n{args}" && input["revision"]=="r1")
        );
        root["event"] = Value::Null;
        root["answers"] = json!([{"call":1,"output":{"status":"saved"}}]);
        client.eval(&root.to_string()).unwrap();
        root["answers"] = json!([]);
        let prompt = "Review the source. ".repeat(27_500);
        root["settings"]["aliases"]["aliases"] = json!({"big": &prompt});
        root["event"] = json!({"kind":"press","id":"t:big"});
        client.eval(&root.to_string()).unwrap();
        root["event"] = json!({"kind":"input","id":"search","value":"source"});
        let frame = client.eval(&root.to_string()).unwrap();
        let crate::plugin_aot::PluginUiNode::Vstack { children, .. } = &frame.screens[0].tree else {
            panic!("expected alias screen");
        };
        assert!(children.iter().any(|node| matches!(
            node,
            crate::plugin_aot::PluginUiNode::Text { text, .. } if text == &prompt
        )));
        root["event"] = json!({"kind":"press","id":"t:big"});
        client.eval(&root.to_string()).unwrap();
        root["event"] = json!({"kind":"press","id":"c:big"});
        let frame = client.eval(&root.to_string()).unwrap();
        assert!(
            matches!(
                &frame.effects[..],
                [PluginEffect::Copy { text }, PluginEffect::Toast { .. }] if text == &prompt
            )
        );
    }
    #[test]
    #[ignore = "requires HEXU_WASM_ALIAS"]
    fn alias_permissions() {
        let (path, _) = fixture();
        let mut client = Client::load("alias", &path).unwrap();
        let send = PluginEffect::SendMessage {
            agent_id: "other".into(),
            text: "text".into(),
            call: 2,
        };
        let request =
            json!({"event":{"kind":"command","id":"/gm"},"agentId":"a","aliases":{"gm":"hi"}});
        assert!(client.authorize(&request, &[send], "aliases").is_err());
        let write = PluginEffect::Rpc {
            method: "settings.aliases.write".into(),
            call: Some(1),
            input: json!({"revision":"r1","values":{"aliases":{}}}),
        };
        assert!(
            client
                .authorize(&json!({"revision":"r1"}), &[write], "aliases")
                .is_err()
        );
        assert!(
            client
                .authorize(
                    &request,
                    &[PluginEffect::OpenUrl {
                        url: "https://example.org".into()
                    }],
                    "aliases"
                )
                .is_err()
        );
        assert!(
            client
                .authorize(
                    &request,
                    &[PluginEffect::Answer {
                        call: 42,
                        output: Value::Null,
                        error: None
                    }],
                    "aliases"
                )
                .is_err()
        );
    }

    #[test]
    #[ignore = "requires HEXU_WASM_ALIAS"]
    fn alias_timings() {
        let (path, mut root) = fixture();
        measure("alias load", 100, || {
            std::hint::black_box(Client::load("alias", &path).unwrap());
        });
        let mut client = Client::load("alias", &path).unwrap();
        root["openScreen"] = json!("aliases");
        root["agents"] = json!({"agent":{"id":"agent"}});
        let request = root.to_string();
        measure("alias render", 2000, || {
            std::hint::black_box(client.eval(&request).unwrap());
        });
        println!(
            "remaining fuel {}",
            client.guest.store.get_fuel().unwrap()
        );
        root["event"] = json!({"kind":"command","id":"/a","value":"all","gen":1});
        let event = root.to_string();
        measure("alias event", 2000, || {
            std::hint::black_box(client.eval(&event).unwrap());
        });
        #[cfg(target_os = "linux")]
        if let Some(path) = std::env::var_os("HEXU_NATIVE_ALIAS") {
            let path = std::path::PathBuf::from(path);
            use crate::plugin_aot::AotPlugin;
            measure("native load", 100, || {
                std::hint::black_box(AotPlugin::load(&path).unwrap());
            });
            let old = AotPlugin::load(&path).unwrap();
            let mut frame = old.eval(&request).unwrap();
            let sub = frame
                .subscriptions
                .iter()
                .find(|s| s.name == "alias.watch")
                .unwrap()
                .id;
            let mut input: Value = serde_json::from_str(&request).unwrap();
            input["answers"] = json!([{"sub":sub,"kind":"event","event":{"revision":"r1","aliases":{"gm":"good morning","a":"/gm {args}"}}}]);
            frame = old.eval(&input.to_string()).unwrap();
            assert!(frame.commands.iter().any(|c| c.id == "/a"));
            measure("native render", 2000, || {
                frame = old.eval(&request).unwrap();
            });
            let mut event: Value = serde_json::from_str(&event).unwrap();
            measure("native event", 2000, || {
                event["event"]["gen"] = frame.run.into();
                frame = old.eval(&event.to_string()).unwrap();
            });
            assert!(frame.effects.iter().any(
                |e| matches!(e,PluginEffect::SendMessage{text,..} if text=="good morning all")
            ));
        }
    }
}

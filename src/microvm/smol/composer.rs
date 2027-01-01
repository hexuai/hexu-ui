use super::*;

type Inspection = Job<Option<(Runtime, Session)>>;

#[derive(Default)]
pub struct Composer {
    target: Option<(String, String, String)>,
    inspection: Option<Inspection>,
    operation: Option<((String, String, String), Inspection)>,
    pub confirm_destroy: Option<String>,
}

impl Composer {
    pub fn target(&self) -> Option<&(String, String, String)> {
        self.target.as_ref()
    }

    pub fn busy(&self) -> bool {
        self.operation.as_ref().is_some_and(|(_, job)| job.get().is_none())
    }

    pub fn refresh(&mut self) {
        self.inspection = None;
        self.confirm_destroy = None;
    }

    pub fn update(&mut self, ctx: &egui::Context, target: Option<(&str, &str, &str)>, inspect: bool) -> Option<String> {
        if self.target.as_ref().map(|(host, id, dir)| (host.as_str(), id.as_str(), dir.as_str())) != target {
            self.target = target.map(|(host, id, dir)| (host.into(), id.into(), dir.into()));
            self.refresh();
        }
        let mut error = None;
        if let Some((target, job)) = self.operation.take_if(|(_, job)| job.get().is_some()) {
            match job.get().unwrap() {
                Ok(_) if self.target.as_ref() == Some(&target) => self.inspection = Some(job),
                Err(reason) => {
                    error = Some(reason.clone());
                    self.refresh();
                }
                Ok(_) => {}
            }
        }
        if let Some((_, _, folder)) = &self.target
            && inspect
            && self.inspection.is_none()
            && !self.busy()
        {
            self.inspection = Some(discover(ctx.clone(), folder.clone()));
        }
        error
    }

    pub fn current(&self) -> Option<(&Runtime, &Machine)> {
        let (runtime, session) = self.inspection.as_ref()?.get()?.as_ref().ok()?.as_ref()?;
        Some((runtime, session.machine.as_ref()?))
    }

    pub fn inspection_error(&self) -> Option<&str> {
        self.inspection.as_ref()?.get()?.as_ref().err().map(String::as_str)
    }

    pub fn submit(&mut self, ctx: egui::Context, cfg: &Settings, action: Action) {
        let Some(target) = self.target.clone() else {
            return;
        };
        let Some((rt, machine)) = self.current() else {
            return;
        };
        let rt = rt.clone();
        let cfg = machine.settings(cfg);
        let name = machine.name().to_owned();
        let folder = target.2.clone();
        let job = if cfg!(test) {
            Arc::new(OnceLock::from(Err(format!("{action:?}"))))
        } else {
            #[cfg(not(target_arch = "wasm32"))]
            {
                worker(ctx, move |executor| {
                    let root = state_dir().ok_or("No private state directory.")?.join("microvm");
                    let session = executor.block_on(operate(&root, &rt, &cfg, &folder, Some(&name), action))?;
                    Ok(Some((rt, session)))
                })
            }
            #[cfg(target_arch = "wasm32")]
            {
                let _ = (ctx, rt, cfg, folder, name, action);
                unavailable()
            }
        };
        self.operation = Some((target, job));
    }

    #[cfg(test)]
    pub fn fixture(&mut self, target: (String, String, String), status: Status) {
        self.target = Some(target);
        self.inspection = Some(Arc::new(OnceLock::from(Ok(Some((
            Runtime::fixture(),
            Session {
                machine: Some(Machine {
                    record: Record {
                        version: 2,
                        phase: Phase::Live,
                        limits: Some(Limits::default()),
                        folder: "/repo".into(),
                        name: "hexu-test".into(),
                        owner: "test".into(),
                        image: "test".into(),
                        writable: false,
                        offline: true,
                    },
                    status,
                    branchable: true,
                    limits: Limits::default(),
                }),
                output: None,
            },
        ))))));
    }
}

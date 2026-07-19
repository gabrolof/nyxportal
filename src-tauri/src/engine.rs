#![cfg(windows)]
//! Orchestrator: owns the wallpaper windows/renderers and diffs them against
//! the config + monitor layout.

use crate::config::{Config, Source, SourceKind};
use crate::monitors::{self, WindowPlan};
use crate::renderer::{self, Renderer};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use tauri::AppHandle;

static LABEL_SEQ: AtomicUsize = AtomicUsize::new(0);

struct Item {
    renderer: Box<dyn Renderer>,
    plan: WindowPlan,
}

#[derive(Default)]
pub struct Engine {
    items: HashMap<String, Item>,
    suspended: bool,
}

fn plan_key(plan: &WindowPlan) -> String {
    plan.monitor_id.clone().unwrap_or_else(|| "span".to_string())
}

fn create_renderer(
    app: &AppHandle,
    cfg: &Config,
    plan: &WindowPlan,
) -> anyhow::Result<Box<dyn Renderer>> {
    let label = format!("wp-{}", LABEL_SEQ.fetch_add(1, Ordering::Relaxed));
    Ok(match plan.source.kind {
        SourceKind::Video => Box::new(renderer::video::VideoRenderer::new(
            app,
            &label,
            std::path::Path::new(&plan.source.path_or_url),
            plan.rect,
            cfg.crossfade.clone(),
            false,
        )?),
        SourceKind::Html | SourceKind::Url => Box::new(renderer::webview::WebViewRenderer::new(
            app, &label, &plan.source, plan.rect,
        )?),
    })
}

impl Engine {
    /// Reconcile live wallpaper windows with `plan_windows(cfg, monitors)`.
    /// Returns errors per plan (engine keeps whatever else worked).
    pub fn apply(&mut self, app: &AppHandle, cfg: &Config) -> Vec<(Source, anyhow::Error)> {
        let mons = monitors::enumerate();
        let plans = monitors::plan_windows(cfg, &mons);
        let mut errors = Vec::new();

        let wanted: HashMap<String, WindowPlan> =
            plans.into_iter().map(|p| (plan_key(&p), p)).collect();

        // Tear down what should no longer exist or whose source changed.
        let stale: Vec<String> = self
            .items
            .iter()
            .filter(|(k, item)| {
                wanted.get(*k).map(|p| p.source != item.plan.source).unwrap_or(true)
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in stale {
            if let Some(item) = self.items.remove(&k) {
                item.renderer.destroy();
            }
        }

        // Create/resize the rest.
        for (k, plan) in wanted {
            match self.items.get_mut(&k) {
                Some(item) => {
                    if item.plan.rect != plan.rect {
                        item.renderer.resize(plan.rect);
                        item.plan = plan;
                    }
                }
                None => match create_renderer(app, cfg, &plan) {
                    Ok(mut renderer) => {
                        if self.suspended {
                            renderer.suspend();
                        }
                        self.items.insert(k, Item { renderer, plan });
                    }
                    Err(e) => errors.push((plan.source.clone(), e)),
                },
            }
        }
        errors
    }

    pub fn suspend_all(&mut self) {
        self.suspended = true;
        for item in self.items.values_mut() {
            item.renderer.suspend();
        }
    }

    pub fn resume_all(&mut self) {
        self.suspended = false;
        for item in self.items.values_mut() {
            item.renderer.resume();
        }
    }

    pub fn is_suspended(&self) -> bool {
        self.suspended
    }

    pub fn hosts_alive(&self) -> bool {
        self.items.values().all(|i| i.renderer.host_alive())
    }

    /// Recover after an explorer.exe restart. If our windows survived, a plain
    /// re-attach into the new WorkerW suffices; if they were destroyed with
    /// their old host (children die with parents), rebuild them from config.
    pub fn recover(&mut self, app: &AppHandle, cfg: &Config) {
        let windows_alive = self.items.values().all(|i| i.renderer.window_alive());
        if windows_alive {
            tracing::info!("explorer restarted; re-attaching wallpaper windows");
            for item in self.items.values_mut() {
                if let Err(e) = item.renderer.reattach(item.plan.rect) {
                    tracing::warn!("reattach failed: {e}");
                }
            }
        } else {
            tracing::info!("wallpaper windows died with explorer; rebuilding");
            self.destroy_all();
            for (src, e) in self.apply(app, cfg) {
                tracing::warn!("rebuild failed for {:?}: {e}", src.path_or_url);
            }
        }
    }

    pub fn destroy_all(&mut self) {
        for (_, item) in self.items.drain() {
            item.renderer.destroy();
        }
    }

    pub fn has_wallpapers(&self) -> bool {
        !self.items.is_empty()
    }
}

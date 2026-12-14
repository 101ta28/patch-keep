#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
mod api;
mod view;

use api::*;
use clap::Parser;
use gpui_kit::{
    component::{
        Theme, ThemeMode,
        input::{InputEvent, InputState},
    },
    *,
};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};

#[derive(Parser)]
#[command(version, about = "PatchKeep Console")]
struct Options {
    #[arg(long, conflicts_with = "state")]
    lab: Option<PathBuf>,
    #[arg(long)]
    state: Option<PathBuf>,
    #[arg(long, requires = "lab", default_value = "console")]
    actor: String,
    #[arg(long)]
    policy: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Devices,
    Plans,
    Jobs,
    History,
}

#[derive(Clone)]
enum Action {
    Page(Page),
    Select(String),
    Offset(usize),
    Refresh,
    FilterManual,
    Dismiss,
    Inspect(Vec<String>),
    Review(String),
    NewPlan(String, bool),
    Create,
    Gate(String, String, String),
    Confirm,
    Log(String),
    MoreLogs,
    Event(usize),
    Toggle(String),
    Ask(String, Vec<String>),
    Run(Vec<String>),
    Back,
}
#[derive(Clone, Default)]
enum Panel {
    #[default]
    Summary,
    Inspect,
    Plan(String),
    New(String, bool),
    Gate(String, String, String),
    Logs(String),
    Ask(String, Vec<String>),
}

struct Console {
    api: Api,
    page: Page,
    manual_only: bool,
    offset: usize,
    data: Value,
    selected: String,
    panel: Panel,
    detail: Value,
    events: Vec<Value>,
    expanded: Option<usize>,
    open: std::collections::HashSet<String>,
    note: Entity<InputState>,
    policy: Entity<InputState>,
    search: Entity<InputState>,
    busy: bool,
    polling: bool,
    generation: u64,
    error: String,
    disconnected: String,
    notice: String,
}

impl Console {
    fn new(opt: Options, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let lab = opt.lab.is_some();
        let path = opt.lab.or(opt.state).unwrap_or_else(|| {
            PathBuf::from(
                std::env::var_os("ProgramFiles").unwrap_or_else(|| "C:\\Program Files".into()),
            )
            .join("PatchKeep-State")
        });
        let policy = opt
            .policy
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("端末名・ID で検索"));
        cx.subscribe(&search, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify()
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let Some(this) = this.upgrade() else { break };
                this.update(cx, |s, cx| s.refresh(cx));
            }
        })
        .detach();
        let mut s = Self {
            api: Api {
                path,
                lab,
                actor: opt.actor,
            },
            page: Page::Devices,
            manual_only: false,
            offset: 0,
            data: Value::Null,
            selected: String::new(),
            panel: Panel::Summary,
            detail: Value::Null,
            events: vec![],
            expanded: None,
            open: Default::default(),
            note: cx
                .new(|cx| InputState::new(window, cx).placeholder("確認した表示や調査結果を記入")),
            policy: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("ポリシーのパス（.toml）")
                    .default_value(policy)
            }),
            search,
            busy: false,
            polling: false,
            generation: 0,
            error: String::new(),
            disconnected: String::new(),
            notice: String::new(),
        };
        s.refresh(cx);
        s
    }
    fn rows(&self, query: &str) -> Vec<Value> {
        let mut seen = std::collections::HashSet::new();
        let records = array(&self.data, "records");
        let rows = match self.page {
            Page::Devices => array(&self.data, "devices")
                .iter()
                .map(|d| {
                    let mut r = records
                        .iter()
                        .find(|r| r["device"] == d["device"] && r["active"] == true)
                        .or_else(|| records.iter().find(|r| r["device"] == d["device"]))
                        .cloned()
                        .unwrap_or(json!({}));
                    r["device"] = d["device"].clone();
                    r["key"] = d["device"].clone();
                    r
                })
                .collect::<Vec<_>>(),
            _ => records
                .iter()
                .filter(|r| r["visible"] == true)
                .filter_map(|r| {
                    let key = match self.page {
                        Page::Plans => plan_id(r),
                        Page::Jobs if r["active"] == true => val(r, "job"),
                        Page::History if r["active"] == false => val(r, "job"),
                        _ => return None,
                    };
                    if key.is_empty() || !seen.insert(key) {
                        return None;
                    }
                    let mut item = r.clone();
                    item["key"] = json!(key);
                    Some(item)
                })
                .collect(),
        };
        let q = query.trim().to_lowercase();
        rows.into_iter()
            .filter(|r| !self.manual_only || manual_step(r).is_some())
            .filter(|r| {
                q.is_empty()
                    || [
                        self.name(r),
                        val(r, "key"),
                        val(r, "device"),
                        val(r, "group"),
                        val(r, "policy"),
                        val(r, "plan"),
                        val(r, "job"),
                    ]
                    .iter()
                    .any(|v| v.to_lowercase().contains(&q))
            })
            .collect()
    }
    fn device(&self, r: &Value) -> &Value {
        array(&self.data, "devices")
            .iter()
            .find(|d| d["device"] == r["device"])
            .unwrap_or(&Value::Null)
    }
    fn name(&self, r: &Value) -> &str {
        val(self.device(r), "name")
    }
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.polling || self.busy {
            return;
        }
        self.polling = true;
        let api = self.api.clone();
        let offset = self.offset;
        let generation = self.generation;
        let logs = if let Panel::Logs(job) = &self.panel {
            Some((job.clone(), self.cursor()))
        } else {
            None
        };
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let data = api.overview(offset)?;
                    let page = logs
                        .map(|(job, after)| api.logs(&job, &after))
                        .transpose()?;
                    Ok::<_, anyhow::Error>((data, page))
                })
                .await;
            if let Some(this) = this.upgrade() {
                this.update(cx, |s, cx| {
                    s.polling = false;
                    if s.generation != generation || s.offset != offset {
                        s.refresh(cx);
                        return;
                    }
                    match result {
                        Ok((data, page)) => {
                            s.data = data;
                            s.disconnected.clear();
                            if let Some(events) = page {
                                s.append(events);
                            }
                        }
                        Err(e) => s.disconnected = format!("{e:#}"),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
    fn cursor(&self) -> String {
        self.events
            .last()
            .and_then(|v| v["seq"].as_u64())
            .unwrap_or_default()
            .to_string()
    }
    fn append(&mut self, v: Value) {
        if let Value::Array(rows) = v {
            for r in rows {
                if self
                    .events
                    .last()
                    .is_none_or(|e| e["seq"].as_u64() < r["seq"].as_u64())
                {
                    self.events.push(r);
                }
            }
        }
    }
    fn request(&mut self, cmd: Vec<String>, panel: Panel, cx: &mut Context<Self>) {
        let api = self.api.clone();
        self.busy = true;
        self.generation += 1;
        self.error.clear();
        self.notice.clear();
        let approval = cmd
            .get(1)
            .filter(|_| cmd.first().is_some_and(|s| s == "plan"))
            .filter(|s| matches!(s.as_str(), "approve" | "revoke"))
            .and_then(|_| cmd.get(2))
            .cloned();
        let reserved = cmd.first().is_some_and(|s| s == "run");
        let cursor = self.cursor();
        cx.spawn(async move |this, cx| {
            let log_job = if let Panel::Logs(job) = &panel {
                Some(job.clone())
            } else {
                None
            };
            let review = if let Panel::Plan(id) = &panel {
                Some(id.clone())
            } else {
                None
            };
            let result = cx
                .background_executor()
                .spawn(async move {
                    if let Some(id) = review {
                        api.review(&id)
                    } else if let Some(job) = log_job {
                        api.logs(&job, &cursor)
                    } else {
                        api.call(&cmd)
                    }
                })
                .await;
            if let Some(this) = this.upgrade() {
                this.update(cx, |s, cx| {
                    s.busy = false;
                    match result {
                        Ok(v) => {
                            match &panel {
                                Panel::Summary => {
                                    if let Some(id) = approval {
                                        s.panel = Panel::Summary;
                                        s.request(vec![], Panel::Plan(id), cx);
                                        cx.notify();
                                        return;
                                    }
                                    if reserved {
                                        s.page = Page::Jobs;
                                        s.manual_only = false;
                                        s.offset = 0;
                                        s.selected = v["id"]
                                            .as_str()
                                            .filter(|_| v["jobs"].is_null())
                                            .or(v["jobs"][0]["job"].as_str())
                                            .unwrap_or_default()
                                            .to_string();
                                    }
                                    s.notice =
                                        "操作を受け付けました。最新の状態を確認してください。"
                                            .into();
                                }
                                Panel::Logs(_) => s.append(v),
                                Panel::New(_, _) => {
                                    s.selected = v["id"]
                                        .as_str()
                                        .or(v["plan"]["id"].as_str())
                                        .unwrap_or_default()
                                        .into();
                                    s.page = Page::Plans;
                                    s.manual_only = false;
                                    s.offset = 0;
                                    s.panel = Panel::Summary;
                                    s.request(vec![], Panel::Plan(s.selected.clone()), cx);
                                    cx.notify();
                                    return;
                                }
                                _ => s.detail = v,
                            }
                            s.panel = panel;
                        }
                        Err(e) => s.error = format!("{e:#}"),
                    }
                    s.refresh(cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }
    fn act(&mut self, a: Action, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if !matches!(
            a,
            Action::Toggle(_) | Action::Event(_) | Action::Refresh | Action::MoreLogs
        ) {
            self.open.clear();
        }
        self.error.clear();
        self.notice.clear();
        if !self.disconnected.is_empty()
            && matches!(a, Action::Confirm | Action::Run(_) | Action::Create)
        {
            self.refresh(cx);
            return;
        }
        if matches!(
            a,
            Action::Back
                | Action::Select(_)
                | Action::Page(_)
                | Action::FilterManual
                | Action::NewPlan(..)
                | Action::Offset(_)
        ) {
            self.events.clear();
            self.generation += 1;
        }
        match a {
            Action::FilterManual => {
                self.manual_only = !self.manual_only;
                self.selected.clear();
                self.panel = Panel::Summary;
            }
            Action::Page(p) => {
                self.manual_only = false;
                self.page = p;
                self.selected.clear();
                self.offset = 0;
                self.panel = Panel::Summary;
                self.search.update(cx, |s, cx| s.set_value("", window, cx));
                self.refresh(cx);
            }
            Action::Offset(n) => {
                self.offset = n;
                self.selected.clear();
                self.panel = Panel::Summary;
                self.refresh(cx);
            }
            Action::Refresh => self.refresh(cx),
            Action::Select(key) => {
                self.selected = key.clone();
                self.panel = Panel::Summary;
                if self.page == Page::Plans {
                    self.request(vec![], Panel::Plan(key), cx);
                }
            }
            Action::Back => {
                self.panel = Panel::Summary;
                self.events.clear();
            }
            Action::Dismiss => {}
            Action::Review(id) => self.request(vec![], Panel::Plan(id), cx),
            Action::Inspect(cmd) => self.request(cmd, Panel::Inspect, cx),
            Action::NewPlan(key, group) => self.panel = Panel::New(key, group),
            Action::Create => {
                if let Panel::New(key, group) = &self.panel {
                    let path = self.policy.read(cx).value().trim().to_string();
                    let mut cmd = args(&[
                        "plan",
                        "create",
                        if *group { "--group" } else { "--device" },
                        key,
                    ]);
                    if path.is_empty() && self.api.lab && !*group {
                        cmd.extend(args(&["--window-minutes", "30"]));
                    } else if path.is_empty() {
                        self.error = "ポリシーのパスを入力してください。".into();
                        cx.notify();
                        return;
                    } else {
                        cmd.extend(args(&["--policy", &path]));
                    }
                    self.search.update(cx, |s, cx| s.set_value("", window, cx));
                    self.request(cmd, self.panel.clone(), cx);
                }
            }
            Action::Gate(job, device, gate) => {
                self.note.update(cx, |s, cx| s.set_value("", window, cx));
                self.request(
                    args(&["inventory", "--device", &device]),
                    Panel::Gate(job, device, gate),
                    cx,
                );
            }
            Action::Confirm => {
                if let Panel::Gate(job, device, gate) = &self.panel {
                    let note = self.note.read(cx).value().trim().to_string();
                    if note.is_empty() || self.detail["device"] != *device {
                        self.error = "対象端末と確認記録を確認してください。".into();
                    } else {
                        let boot = self.detail["boot"].to_string();
                        let mut cmd = match gate.as_str() {
                            "resolve" => args(&["resolve", job]),
                            "close" => args(&["resolve", job, "--close"]),
                            _ => args(&["confirm", job, gate]),
                        };
                        cmd.extend(args(&["--boot", &boot, "--note", &note]));
                        self.request(cmd, Panel::Summary, cx);
                    }
                }
            }
            Action::Log(job) => {
                self.events.clear();
                self.expanded = None;
                self.request(vec![], Panel::Logs(job), cx);
            }
            Action::MoreLogs => {
                if matches!(self.panel, Panel::Logs(_)) {
                    self.request(vec![], self.panel.clone(), cx);
                }
            }
            Action::Toggle(id) => {
                if !self.open.remove(&id) {
                    self.open.insert(id);
                }
            }
            Action::Event(i) => {
                self.expanded = if self.expanded == Some(i) {
                    None
                } else {
                    Some(i)
                }
            }
            Action::Ask(label, cmd) => self.panel = Panel::Ask(label, cmd),
            Action::Run(cmd) => {
                if cmd.first().is_some_and(|s| s == "run") {
                    self.search.update(cx, |s, cx| s.set_value("", window, cx));
                }
                self.request(cmd, Panel::Summary, cx);
            }
        }
        cx.notify();
    }
}
fn manual_step(r: &Value) -> Option<&'static str> {
    if r["active"] != true || r["paused"] == true || r["offline_since"].is_number() {
        return None;
    }
    match val(r, "state") {
        "awaiting_maintenance"
            if r["stop"].is_null() && r["wave"].as_u64() <= r["released"].as_u64() =>
        {
            Some("端末で現在のモードを確認してください。")
        }
        "awaiting_protection_restore" if r["maintenance_mode"] == true => {
            Some("維持モードでの変更を保存し、保存結果を確認してください。")
        }
        "awaiting_protection_restore" => {
            Some("製品の手順に沿って保護復帰の準備を確認してください。")
        }
        "awaiting_restored_boot" => Some("復元モードで再起動し、保護が有効か確認してください。"),
        _ => None,
    }
}

fn plan_id(r: &Value) -> &str {
    r["rollout"].as_str().unwrap_or_else(|| val(r, "plan"))
}

fn main() {
    let opt = Options::parse();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit()
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1200.), px(760.)), cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(760.), px(540.))),
                    ..Default::default()
                },
                cx,
                move |window, cx| {
                    Theme::change(ThemeMode::Light, None, cx);
                    Theme::update(cx, |t| {
                        t.font_family = if cfg!(windows) {
                            "Yu Gothic UI"
                        } else {
                            "Noto Sans CJK JP"
                        }
                        .into();
                        t.radius = px(8.);
                        t.button_primary = rgb(0x235ad6).into();
                        t.button_primary_hover = rgb(0x1949bc).into();
                        t.button_primary_active = rgb(0x163e95).into();
                        t.primary = rgb(0x235ad6).into();
                        t.primary_foreground = rgb(0xffffff).into();
                    });
                    window.set_window_title("PatchKeep Console");
                    cx.new(|cx| Console::new(opt, window, cx))
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

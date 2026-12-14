use super::*;
use gpui_kit::{
    assets::IconName as I,
    component::{
        Disableable, Icon, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        input::Input,
        scroll::ScrollableElement,
    },
    prelude::FluentBuilder,
};

const INK: u32 = 0x17243c;
const SUB: u32 = 0x586980;
const LINE: u32 = 0xdde4ee;
const BLUE: u32 = 0x235ad6;
const TINT: u32 = 0xecf3ff;
const WHITE: u32 = 0xffffff;
const BG: u32 = 0xf4f6fa;
const GREEN: u32 = 0x087454;
const RED: u32 = 0xb52b3c;
const AMBER: u32 = 0x975b08;

fn row() -> Div {
    div().flex().items_center().gap_2()
}
fn col() -> Div {
    div().flex().flex_col().min_w_0()
}
fn text(t: impl Into<SharedString>, size: f32, color: u32) -> Div {
    div()
        .text_size(px(size))
        .text_color(rgb(color))
        .child(t.into())
}
fn title(t: impl Into<SharedString>) -> Div {
    text(t, 15., INK).font_weight(FontWeight::SEMIBOLD)
}
fn sub(t: impl Into<SharedString>) -> Div {
    text(t, 12., SUB)
}
fn card() -> Div {
    col()
        .rounded(px(16.))
        .bg(rgb(WHITE))
        .overflow_hidden()
        .min_h_0()
}
fn icon(name: I, c: u32) -> Icon {
    Icon::new(name).small().text_color(rgb(c))
}
fn dot(c: u32) -> Div {
    div().size(px(7.)).flex_shrink_0().rounded_full().bg(rgb(c))
}
fn badge(t: &str, c: u32) -> Div {
    row()
        .px_2p5()
        .py_1()
        .flex_shrink_0()
        .rounded_full()
        .bg(rgb(match c {
            GREEN => 0xe5f6ee,
            RED => 0xffebee,
            AMBER => 0xfff3d9,
            BLUE => TINT,
            _ => 0xeff2f6,
        }))
        .child(text(t.to_owned(), 12., c).font_weight(FontWeight::MEDIUM))
}
fn pair(k: &str, v: impl Into<SharedString>) -> Div {
    field(k, v, false)
}
fn field(k: &str, v: impl Into<SharedString>, compact: bool) -> Div {
    row()
        .items_start()
        .child(
            sub(k.to_owned())
                .w(px(if compact { 58. } else { 90. }))
                .flex_shrink_0(),
        )
        .child(
            text(v, if compact { 12. } else { 13. }, INK)
                .flex_1()
                .min_w_0(),
        )
}
fn short(id: &str) -> String {
    id.chars().take(8).collect()
}
fn when(r: &Value) -> (&'static str, u32) {
    if r["offline_since"].is_number() {
        return ("通信断", RED);
    }
    if r["paused"] == true {
        return ("一時停止", AMBER);
    }
    match val(r, "state") {
        "needs_attention" => ("要調査", RED),
        "awaiting_replan" => ("再計画待ち", RED),
        "completed" => ("完了", GREEN),
        "cancelled" => ("取消済み", SUB),
        "installing" => ("更新中", BLUE),
        "rebooting" => ("再起動中", BLUE),
        "cancelling" => ("取消処理中", AMBER),
        "releasing_for_restore" => ("許可を回収中", BLUE),
        "awaiting_protection_restore" => ("保護復帰待ち", AMBER),
        "awaiting_restored_boot" => ("復帰確認待ち", AMBER),
        "persistence_check" => ("永続性を検証中", BLUE),
        _ if r["stop"].is_string() => ("配信停止", RED),
        _ if r["wave"].as_u64() > r["released"].as_u64() => ("Wave 待ち", SUB),
        "awaiting_maintenance" => ("モード確認待ち", AMBER),
        "reconciling" => ("照合中", BLUE),
        _ if r["approved_by"].is_string() => ("承認済み", GREEN),
        _ if r["plan"].is_string() => ("未承認", AMBER),
        _ => ("未計画", SUB),
    }
}
fn gate_title(g: &str) -> &'static str {
    match g {
        "administrator-ready" => "管理者モードを確認",
        "maintenance-ready" => "維持モードを確認",
        "commit-and-restore" => "保護復帰に進む",
        "saved-and-restore" => "保存を確認して復帰に進む",
        "protection-restored" => "復元モードでの起動を確認",
        "resolve" => "調査結果を記録して再照合",
        _ => "調査結果を記録して終了",
    }
}
fn event_name(kind: &str) -> &str {
    match kind {
        "reserved" => "端末を予約",
        "approved" => "計画を承認",
        "planned" => "計画を作成",
        "verified" => "更新後の検証",
        "send_intent" => "操作の送信を記録",
        "runner_accepted" => "Runner が受付",
        "action_reconciled" => "処理結果を照合",
        "offline" => "通信断",
        "reconnected" => "再接続",
        "maintenance_ready" => "作業モードを確認",
        "persistence_verification" => "復元後の永続性検証",
        "needs_attention" => "調査が必要です",
        "protection_restored" => "保護復帰を確認",
        "start_blocked" => "開始を保留",
        "submit_unconfirmed" => "応答を確認できません",
        "commit_and_restore" => "保護復帰を開始",
        "runner_progress" => "実行状況",
        "wave_approved" => "Wave を承認",
        _ => kind,
    }
}
fn target_info(t: &Value) -> Div {
    let provider = val(t, "provider");
    let mut p = col().gap_1().p_4().rounded(px(10.)).bg(rgb(BG));
    match provider {
        "wua" | "mock_wua" => {
            p = p
                .child(title("Windows Update"))
                .child(pair("更新 ID", val(t, "update_id").to_owned()))
                .child(pair("リビジョン", t["revision"].to_string()))
                .child(pair("配布元", val(t, "source").to_owned()));
            for bundle in array(t, "bundles") {
                p = p.child(pair("同梱", bundle.to_string()));
            }
        }
        "winget" | "mock_win_get" => {
            p = p
                .child(title(val(t, "package_id").to_owned()))
                .child(pair("バージョン", val(t, "version").to_owned()))
                .child(pair("配布元", val(t, "source").to_owned()))
                .child(pair("適用範囲", val(t, "scope").to_owned()));
        }
        "installer" => {
            p = p
                .child(title(val(&t["definition"], "id").to_owned()))
                .child(json_view(&t["definition"]))
        }
        _ => p = p.child(json_view(t)),
    }
    p
}
fn progress(r: &Value) -> Div {
    let stage = match val(r, "state") {
        "completed" => 4,
        "persistence_check" => 3,
        "awaiting_protection_restore" | "awaiting_restored_boot" | "releasing_for_restore" => 2,
        "installing" | "rebooting" | "reconciling" => 1,
        "needs_attention" | "awaiting_replan" | "cancelled" | "cancelling" => return div(),
        _ => 0,
    };
    row().children(
        ["作業確認", "更新・照合", "保護復帰", "復元後検証"]
            .iter()
            .enumerate()
            .map(|(i, label)| {
                let c = if i < stage {
                    GREEN
                } else if i == stage {
                    BLUE
                } else {
                    SUB
                };
                col()
                    .flex_1()
                    .gap_1p5()
                    .child(
                        div()
                            .h(px(4.))
                            .rounded_md()
                            .bg(rgb(if i > stage { LINE } else { c })),
                    )
                    .child(text(label.to_string(), 11., c))
            }),
    )
}
fn diagnostic(v: &Value) -> Div {
    let mut d = col().gap_4();
    if v["boot"].is_number() {
        d = d
            .child(title("端末の状態"))
            .child(pair("起動 ID", v["boot"].to_string()));
        for (k, label) in [
            ("healthy", "正常性"),
            ("interactive_users", "ログイン中"),
            ("pending_reboot", "再起動待ち"),
        ] {
            d = d.child(pair(
                label,
                match v[k].as_bool() {
                    Some(true) => "はい",
                    Some(false) => "いいえ",
                    None => "不明",
                },
            ));
        }
        let w = &v["windows"];
        if !w.is_null() {
            d = d
                .child(pair(
                    "OS",
                    format!("{}  {}", val(w, "os"), val(w, "display_version")),
                ))
                .child(pair("ビルド", format!("{}.{}", w["build"], w["ubr"])))
                .child(pair(
                    "空き容量",
                    format!(
                        "{:.1} GiB",
                        w["free_bytes"].as_f64().unwrap_or_default() / 1073741824.
                    ),
                ));
            let manual = &w["evidence"]["manual"];
            let games = array(manual, "game_clients");
            if !games.is_empty() {
                d = d.child(title("ゲームクライアント")).child(sub(
                    "端末全体の登録情報です。更新は各製品の手順で行ってください。",
                ));
                for g in games {
                    let version = match val(g, "status") {
                        "detected" => val(g, "version"),
                        "not_found" => "登録なし",
                        _ => "不明",
                    };
                    d = d.child(
                        row()
                            .child(text(val(g, "key").to_owned(), 13., INK).flex_1())
                            .child(sub(version.to_owned())),
                    );
                }
            }
            let drivers = &manual["drivers"];
            if let Some(total) = drivers["total"].as_u64() {
                d = d.child(title(format!("ドライバー  {total} 件")));
                if drivers["truncated"] == true {
                    d = d.child(sub("先頭の 256 件を表示しています。"));
                }
                for item in array(drivers, "items") {
                    let signed = match item["signed"].as_bool() {
                        Some(true) => "署名あり",
                        Some(false) => "署名なし",
                        None => "署名不明",
                    };
                    d = d.child(
                        col()
                            .gap_1()
                            .child(text(
                                format!("{}  {}", val(item, "class"), val(item, "name")),
                                13.,
                                INK,
                            ))
                            .child(sub(format!(
                                "{}  {}  {}  {signed}",
                                val(item, "vendor"),
                                item["version"].as_str().unwrap_or("版不明"),
                                val(item, "inf")
                            ))),
                    );
                }
            }
        }
    } else if v["candidates"].is_array() {
        d = d
            .child(title(format!(
                "更新候補  {} 件",
                array(v, "candidates").len()
            )))
            .children(array(v, "candidates").iter().map(target_info));
    } else if v["target_result"].is_string() {
        d = d
            .child(title("再検証"))
            .child(pair("判定", val(v, "target_result").to_owned()));
    } else if v["jobs"].is_array() {
        d = d.child(title("配信レポート"));
        for j in array(v, "jobs") {
            let (state, c) = when(j);
            d = d.child(
                row()
                    .justify_between()
                    .child(title(val(j, "name").to_owned()))
                    .child(badge(state, c)),
            );
            if !j["diagnostic"].is_null() {
                d = d.child(json_view(&j["diagnostic"]));
            }
        }
    } else {
        d = d.child(title("ジョブの詳細"));
    }
    d
}
fn json_view(v: &Value) -> Div {
    col().p_3().gap_1().bg(rgb(BG)).rounded_md().children(
        serde_json::to_string_pretty(v)
            .unwrap_or_default()
            .lines()
            .map(|s| text(s.to_owned(), 12., INK)),
    )
}
fn button(label: impl Into<SharedString>, a: Action, cx: &Context<Console>) -> Button {
    let label = label.into();
    let style = ButtonCustomVariant::new(cx)
        .color(rgb(0xbac8df).into())
        .foreground(rgb(0x344f78).into())
        .hover(rgb(0xe4ecfa).into())
        .active(rgb(0xd7e5fa).into());
    Button::new(label.clone())
        .custom(style)
        .label(label)
        .tab_stop(true)
        .on_click(cx.listener(move |s, _, w, cx| s.act(a.clone(), w, cx)))
}
fn actions() -> Div {
    row().flex_wrap().gap_2p5()
}
fn ask(label: &str, cmd: &[&str], cx: &Context<Console>) -> Button {
    button(label.to_owned(), Action::Ask(label.into(), args(cmd)), cx)
}
fn selectable(id: String, a: Action, cx: &Context<Console>) -> Stateful<Div> {
    let key = a.clone();
    row()
        .id(SharedString::from(id))
        .focusable()
        .tab_stop(true)
        .cursor_pointer()
        .focus_visible(|s| s.border_2().border_color(rgb(BLUE)))
        .on_key_down(cx.listener(move |s, e: &KeyDownEvent, w, cx| {
            if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                s.act(key.clone(), w, cx);
            }
        }))
        .on_click(cx.listener(move |s, _, w, cx| s.act(a.clone(), w, cx)))
}

impl Console {
    fn summary(&self, r: &Value, wide: bool, cx: &Context<Self>) -> Div {
        let device = val(r, "device");
        let job = val(r, "job");
        let plan = plan_id(r);
        let ep = &self.device(r)["endpoint"];
        let mut d = col().gap_4();
        if self.page == Page::Devices {
            d = d
                .child(pair(
                    "接続先",
                    ep["host"].as_str().unwrap_or("模擬端末").to_owned(),
                ))
                .child(pair("端末 ID", device.to_owned()))
                .child(
                    actions()
                        .child(button(
                            "接続診断",
                            Action::Inspect(args(&["doctor", "--device", device])),
                            cx,
                        ))
                        .child(button(
                            "端末情報",
                            Action::Inspect(args(&["inventory", "--device", device])),
                            cx,
                        ))
                        .child(button(
                            "更新候補",
                            Action::Inspect(args(&["scan", "--device", device])),
                            cx,
                        )),
                )
                .child(
                    button("更新計画を作成", Action::NewPlan(device.into(), false), cx)
                        .primary()
                        .icon(I::Plus),
                );
            if !array(&self.data, "groups").is_empty() {
                d = d.child(sub("グループの計画を作成")).child(
                    actions().children(
                        array(&self.data, "groups")
                            .iter()
                            .filter_map(Value::as_str)
                            .map(|g| {
                                button(g.to_string(), Action::NewPlan(g.into(), true), cx)
                                    .icon(I::Layers)
                            }),
                    ),
                );
            }
        }
        if self.page == Page::Plans && r["group"].is_string() {
            return d
                .child(pair("計画 ID", plan.to_owned()))
                .child(pair("承認済み Wave", r["released"].to_string()))
                .child(
                    button("計画の内容を確認", Action::Review(plan.into()), cx)
                        .icon(I::ClipboardList),
                );
        }
        if !plan.is_empty() {
            let label = if r["group"].is_string() {
                format!("{}   /   Wave {}", val(r, "group"), r["wave"])
            } else {
                "単一端末".into()
            };
            let review =
                button("計画を確認", Action::Review(plan.into()), cx).icon(I::ClipboardList);
            if self.page == Page::Devices {
                d = d
                    .child(
                        row()
                            .mt_1()
                            .justify_between()
                            .child(title("最近の計画"))
                            .child(review.small().ghost()),
                    )
                    .child(pair("配信対象", label))
                    .child(pair("終了予定", stamp(&r["end"])));
            } else {
                if r["group"].is_string() {
                    d = d.child(pair("配信対象", label));
                }
                d = d.child(
                    row()
                        .justify_between()
                        .child(col().gap_1().child(sub("終了予定")).child(text(
                            stamp(&r["end"]),
                            13.,
                            INK,
                        )))
                        .child(review),
                );
            }
        }
        if job.is_empty() {
            return d;
        }
        let state = val(r, "state");
        let active = r["active"] == true;
        let mut gates_row = None;
        if active {
            let gates: &[&str] = match state {
                "awaiting_maintenance"
                    if r["stop"].is_null() && r["wave"].as_u64() <= r["released"].as_u64() =>
                {
                    &["administrator-ready", "maintenance-ready"]
                }
                "awaiting_protection_restore" => &["commit-and-restore", "saved-and-restore"],
                "awaiting_restored_boot" => &["protection-restored"],
                "needs_attention" => &["resolve", "close"],
                "awaiting_replan" => &["close"],
                _ => &[],
            };
            for g in gates {
                if (*g == "maintenance-ready" && r["maintenance_allowed"] != true)
                    || (*g == "commit-and-restore" && r["maintenance_mode"] == true)
                {
                    continue;
                }
                let b = button(
                    gate_title(g),
                    Action::Gate(job.into(), device.into(), g.to_string()),
                    cx,
                )
                .disabled(r["paused"] == true);
                let b = if gates_row.is_none() { b.primary() } else { b };
                gates_row = Some(gates_row.unwrap_or_else(actions).child(b));
            }
        }
        if let Some(step) = manual_step(r)
            && let Some(ops) = gates_row.take()
        {
            d = d.child(col().mt_1().gap_3().child(text(step, 13., INK)).child(ops));
        }
        d = d
            .child(title("ジョブの進捗").mt_2())
            .child(progress(r))
            .child(pair("ジョブ ID", job.to_owned()))
            .child(pair(
                "更新操作",
                format!("{} 回要求  /  {} 件照合済み", r["rounds"], r["reconciled"]),
            ))
            .child(pair("再起動", format!("{} 回", r["reboots"])))
            .when(!wide, |d| d.child(pair("最終記録", stamp(&r["utc"]))));
        if r["stop"].is_string() {
            d = d.child(text(format!("配信停止  ·  {}", val(r, "stop")), 13., RED));
        }
        if r["offline_since"].is_number() {
            d = d.child(text(
                format!("{} から通信断", stamp(&r["offline_since"])),
                13.,
                RED,
            ));
        }
        if matches!(state, "needs_attention" | "awaiting_replan") {
            let reason = match val(r, "reason") {
                "missing or unsuccessful runner receipt" => {
                    "更新に失敗したか、実行結果を取得できませんでした。"
                }
                "reconnect deadline exceeded" => "再接続の期限を超えました。",
                "provider identity changed" => "配布元が計画作成時から変わりました。",
                "inventory unavailable" => "端末情報を取得できません。",
                "receipt succeeded but target unverified" => {
                    "更新後の端末で対象の版を確認できませんでした。"
                }
                "runner observation unavailable" => "Runner から状態を取得できませんでした。",
                _ if state == "awaiting_replan" => "更新候補が変わりました。再計画が必要です。",
                _ => "イベント履歴でエラーと直前の操作を確認してください。",
            };
            d = d.child(text(reason, 13., RED));
            if !val(r, "reason").is_empty() {
                d = d.child(sub(val(r, "reason").to_string()));
            }
        }
        if let Some(ops) = gates_row {
            d = d.child(ops);
        }
        let mut controls = actions()
            .child(button("イベント履歴", Action::Log(job.into()), cx).icon(I::Clock))
            .child(button("詳細", Action::Inspect(args(&["show", job])), cx))
            .child(button(
                "再検証",
                Action::Inspect(args(&["verify", job])),
                cx,
            ));
        if active && !matches!(state, "needs_attention" | "cancelling") {
            controls = controls
                .child(if r["paused"] == true {
                    ask("再開", &["resume", job], cx)
                } else {
                    ask("一時停止", &["pause", job], cx)
                })
                .child(ask("取り消す", &["cancel", job], cx));
        }
        d.child(controls)
    }
    fn review_panel(&self, id: &str, r: &Value, cx: &Context<Self>) -> Div {
        let v = &self.detail;
        let hash = val(v, "digest");
        let mut d = col()
            .gap_4()
            .child(title("計画の確認"))
            .child(pair("計画 ID", id.to_owned()))
            .child(pair("ダイジェスト", hash.to_owned()));
        if r["stop"].is_string() {
            d = d.child(text(format!("配信停止  ·  {}", val(r, "stop")), 13., RED));
        }
        for (i, p) in array(v, "plans").iter().enumerate() {
            let wave = &v["members"][i]["wave"];
            let mut item = col()
                .gap_3()
                .when(wave.is_number(), |d| {
                    d.child(title(format!("{}  ·  Wave {}", self.name(p), wave)).mt_2())
                })
                .child(pair("端末 ID", val(p, "device").to_owned()))
                .child(pair("開始", stamp(&p["window_start"])))
                .child(pair("終了", stamp(&p["window_end"])))
                .child(pair("再起動上限", format!("{} 回", p["max_reboots"])))
                .child(pair(
                    "更新対象",
                    format!("{} 件", array(p, "targets").len()),
                ));
            if !p["policy"].is_null() {
                let k = format!("policy-{i}");
                item = item
                    .child(pair("ポリシー", val(&p["policy"], "name").to_owned()))
                    .child(
                        selectable(k.clone(), Action::Toggle(k.clone()), cx)
                            .child(icon(I::ChevronRight, BLUE))
                            .child(text("ポリシーの全設定", 13., BLUE)),
                    );
                if self.open.contains(&k) {
                    item = item.child(json_view(&p["policy"]));
                }
            }
            for target in array(p, "targets") {
                item = item.child(target_info(target));
            }
            d = d.child(item);
        }
        if !v["approved_by"].is_string() {
            d = d.child(
                ask(
                    "この計画を承認",
                    &["plan", "approve", id, "--digest", hash],
                    cx,
                )
                .primary(),
            );
        } else {
            d = d.child(pair("承認者", val(v, "approved_by").to_owned()));
            if !r["job"].is_string() {
                d = d.child(
                    actions()
                        .child(ask("実行を予約", &["run", id], cx).primary())
                        .child(ask("承認を取り消す", &["plan", "revoke", id], cx)),
                );
            } else if r["rollout"].is_string() {
                let mut ops = actions().child(button(
                    "配信レポート",
                    Action::Inspect(args(&["report", "export", id])),
                    cx,
                ));
                if r["group_active"] != true {
                    d = d.child(sub("この配信のジョブはすべて終了しました。"));
                } else if r["stop"].is_string() {
                    ops = ops.child(ask("配信を再開", &["group", "resume", id], cx));
                } else {
                    ops = ops.child(ask("配信を停止", &["group", "pause", id], cx));
                    let next = r["released"].as_u64().unwrap_or_default() + 1;
                    if next <= r["last_wave"].as_u64().unwrap_or_default() {
                        ops = ops.child(
                            ask(
                                &format!("Wave {next} を承認"),
                                &["wave", "approve", id, "--wave", &next.to_string()],
                                cx,
                            )
                            .primary(),
                        );
                    }
                }
                d = d.child(ops);
            }
        }
        d
    }
    fn panel(&self, r: &Value, compact: bool, wide: bool, cx: &Context<Self>) -> Div {
        let content = col().p(px(if compact { 18. } else { 26. })).gap_5().child(
            row()
                .justify_between()
                .child(
                    text(
                        if self.page == Page::Plans && r["group"].is_string() {
                            val(r, "group")
                        } else {
                            self.name(r)
                        }
                        .to_string(),
                        19.,
                        INK,
                    )
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .flex_1(),
                )
                .when(
                    !matches!(self.panel, Panel::Summary | Panel::Ask(..)),
                    |d| {
                        d.child(
                            button("詳細に戻る", Action::Back, cx)
                                .small()
                                .ghost()
                                .icon(I::ArrowLeft),
                        )
                    },
                ),
        );
        let body=match &self.panel{
            Panel::Summary=>self.summary(r,wide,cx),
            Panel::Inspect=>{
                let expanded = self.open.contains("raw") != self.detail["state"].is_string();
                diagnostic(&self.detail)
                    .child(button(if expanded {"JSON を閉じる"}else{"JSON を表示"},Action::Toggle("raw".into()),cx))
                    .when(expanded,|p|p.child(json_view(&self.detail)))
            },
            Panel::Plan(id)=>self.review_panel(id,r,cx),
            Panel::New(key,group)=>{
                let mut p=col().gap_4().child(title("更新計画を作成"))
                    .child(pair(if *group{"グループ"}else{"端末 ID"},key.clone()))
                    .child(sub("ポリシーのファイルパス")).child(Input::new(&self.policy));
                if self.api.lab && !group{p=p.child(sub("空欄の場合は 30 分間の模擬計画を作成します。"));}
                p.child(button("候補を調査して計画を作成",Action::Create,cx).primary())
            }
            Panel::Gate(job,device,gate)=>col().gap(px(if compact {10.}else{16.}))
                .when(!compact,|d|d.child(title("確認記録")))
                .child(field("端末 ID",device.clone(),compact))
                .child(field("ジョブ ID",job.clone(),compact)).child(field("起動 ID",self.detail["boot"].to_string(),compact))
                .child(text(match gate.as_str(){
                    "protection-restored"=>"復元モードで新しく起動し、保護が有効になったことを確認してください。",
                    "commit-and-restore"|"saved-and-restore"=>"製品の正式手順で必要な保存を済ませてください。確定すると変更の許可を終了します。",
                    "close"=>"調査結果を記録して予約を解除します。更新自体は元に戻りません。",
                    "resolve"=>"現在の起動と端末の実状態を確認してください。確定後に照合を再開します。",
                    _=>"この起動で実際に確認した内容を記録してください。確定後、処理が進む場合があります。"
                },13.,AMBER))
                .child(Input::new(&self.note))
                .child(button(gate_title(gate),Action::Confirm,cx).primary()),
            Panel::Ask(label,cmd)=>{
                let mut p=col().gap_4().child(title(format!("{label} － 最終確認")))
                    .child(text("対象と操作を確認してから確定してください。",13.,SUB));
                let group=matches!(cmd[0].as_str(),"plan"|"run"|"wave"|"group");
                if group{
                    p=p.child(pair("計画 ID",cmd[if cmd[0]=="run"{1}else{2}].clone()));
                    if r["group"].is_string(){p=p.child(pair("グループ",val(r,"group").to_owned()));}
                }else{p=p.child(pair("ジョブ ID",cmd[1].clone()));}
                if cmd[0]=="plan" && cmd[1]=="approve"{p=p.child(pair("ダイジェスト",cmd[4].clone())).child(sub("承認後、実行を予約するまで更新は始まりません。"));}
                if cmd[0]=="cancel"{p=p.child(text("実行中の操作を照合してから終了します。適用済みの更新は元に戻りません。",13.,AMBER));}
                p.child(actions().child(button("戻る",Action::Back,cx)).child(button("確定する",Action::Run(cmd.clone()),cx).primary()))
            }
            Panel::Logs(job)=>{
                let mut p=col().gap_2().child(title("イベント履歴")).child(pair("ジョブ ID",job.clone()));
                for (i,e) in self.events.iter().enumerate().rev(){
                    let kind=val(e,"kind");
                    let color=if matches!(kind,"needs_attention"|"start_blocked"|"offline"|"catalog_changed"|"submit_unconfirmed"){RED}else{BLUE};
                    p=p.child(selectable(format!("event-{i}"),Action::Event(i),cx)
                        .py_2().rounded_lg().hover(|d|d.bg(rgb(BG))).child(dot(color)).child(col().flex_1().child(text(event_name(kind).to_owned(),13.,INK))
                        .child(sub(format!("{}  ·  #{}",stamp(&e["utc"]),e["seq"])))).child(icon(I::ChevronRight,SUB)));
                    if let Some(reason)=e["detail"]["evidence"]["reason"].as_str(){p=p.child(text(reason.to_string(),13.,RED));}
                    if self.expanded==Some(i){p=p.child(json_view(&e["detail"]));}
                }
                p.child(button("続きの記録を取得",Action::MoreLogs,cx))
            }
        };
        content.child(body)
    }
}

impl Render for Console {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = w.viewport_size().width;
        let compact = width < px(990.);
        let pad = if compact { 16. } else { 32. };
        let pages = [
            (Page::Devices, "端末一覧", I::Monitor),
            (Page::Plans, "更新計画", I::ClipboardList),
            (Page::Jobs, "ジョブ", I::Activity),
            (Page::History, "履歴", I::Clock),
        ];
        let heading = match self.page {
            Page::Devices => "登録端末",
            Page::Plans => "計画と承認",
            Page::Jobs if self.manual_only => "手動確認待ち",
            Page::Jobs => "進行中のジョブ",
            Page::History => "終了したジョブ",
        };
        let query = self.search.read(cx).value();
        let rows = self.rows(&query);
        if (self.selected.is_empty()
            || (matches!(self.panel, Panel::Summary)
                && !rows.iter().any(|r| r["key"] == self.selected)))
            && let Some(r) = rows.first()
        {
            self.selected = val(r, "key").into();
        }
        let current = rows.iter().find(|r| val(r, "key") == self.selected);
        let online = self.disconnected.is_empty() && !self.data.is_null();
        let mut bar = row()
            .h(px(if compact { 60. } else { 68. }))
            .flex_shrink_0()
            .px(px(pad))
            .gap(px(if compact { 12. } else { 32. }))
            .bg(rgb(WHITE))
            .child(
                row()
                    .gap_2()
                    .child(
                        row()
                            .size(px(34.))
                            .rounded_lg()
                            .justify_center()
                            .bg(rgb(BLUE))
                            .child(Icon::new(I::ShieldCheck).text_color(rgb(WHITE)).large()),
                    )
                    .child(text("PatchKeep", 18., INK).font_weight(FontWeight::BOLD)),
            );
        for (page, name, symbol) in pages {
            let active = page == self.page;
            let c = if active { BLUE } else { SUB };
            bar = bar.child(
                selectable(name.into(), Action::Page(page), cx)
                    .h_full()
                    .px_1()
                    .border_b_2()
                    .border_color(rgb(if active { BLUE } else { WHITE }))
                    .hover(|s| s.bg(rgb(BG)))
                    .child(icon(symbol, c))
                    .child(text(name, 14., c).font_weight(FontWeight::SEMIBOLD)),
            );
        }
        bar = bar.child(div().flex_1()).child(badge(
            if self.api.lab {
                "模擬環境"
            } else {
                "管理環境"
            },
            if self.api.lab { AMBER } else { BLUE },
        ));
        let mut body = col()
            .flex_1()
            .min_h_0()
            .px(px(pad))
            .pt(px(if compact { 16. } else { 26. }))
            .gap(px(if compact { 14. } else { 20. }));
        let mut head = row()
            .child(text(heading, 23., INK).font_weight(FontWeight::BOLD))
            .child(text(format!("{} 件", rows.len()), 13., SUB))
            .child(div().flex_1());
        if self.page == Page::Jobs {
            let filter = button(
                if self.manual_only {
                    "全件に戻る"
                } else {
                    "確認待ちのみ"
                },
                Action::FilterManual,
                cx,
            );
            head = head.child(if self.manual_only {
                filter.primary()
            } else {
                filter
            });
        }
        if self.busy {
            head = head.child(sub("処理中…"));
        }
        head = head
            .child(
                div().w(px(if compact { 190. } else { 256. })).child(
                    Input::new(&self.search)
                        .prefix(icon(I::Search, SUB))
                        .cleanable(true),
                ),
            )
            .child(
                button("再読込", Action::Refresh, cx)
                    .ghost()
                    .icon(I::RefreshCw)
                    .disabled(self.polling || self.busy),
            );
        body = body.child(head);
        if !self.disconnected.is_empty() || !self.error.is_empty() || !self.notice.is_empty() {
            let (t, c) = if !self.disconnected.is_empty() {
                (
                    format!(
                        "管理情報を取得できません。保存先と daemon の起動を確認してください。 {}",
                        self.disconnected
                    ),
                    RED,
                )
            } else if !self.error.is_empty() {
                (self.error.clone(), RED)
            } else {
                (self.notice.clone(), GREEN)
            };
            body = body.child(
                row()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgb(if c == RED { 0xffeded } else { 0xe6f6ee }))
                    .child(text(t, 13., c).flex_1())
                    .when(self.disconnected.is_empty(), |d| {
                        d.child(button("閉じる", Action::Dismiss, cx).small().ghost())
                    }),
            );
        }
        let wide = width >= px(1110.);
        let inset = if compact { 8. } else { 12. };
        let row_pad = if compact { 12. } else { 16. };
        let status_width = if compact { 112. } else { 132. };
        let mut table = card().flex_1().p(px(inset));
        let headers = row()
            .h(px(if compact { 36. } else { 42. }))
            .px(px(row_pad))
            .flex_shrink_0()
            .child(
                sub(if self.page == Page::Plans {
                    "対象 / 計画 ID"
                } else {
                    "端末名"
                })
                .flex_1(),
            )
            .when(wide, |d| d.child(sub("最終記録").w(px(156.))))
            .child(sub("状態").w(px(status_width)));
        let mut list = col()
            .gap_1()
            .id("records")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        for r in &rows {
            let key = val(r, "key");
            let active = key == self.selected;
            let (label, c) =
                if self.page == Page::Plans && r["rollout"].is_string() && r["job"].is_string() {
                    if r["stop"].is_string() {
                        ("配信停止", RED)
                    } else if r["group_active"] == true {
                        ("配信中", BLUE)
                    } else if r["group_complete"] == true {
                        ("完了", GREEN)
                    } else {
                        ("終了", SUB)
                    }
                } else {
                    when(r)
                };
            let ep = &self.device(r)["endpoint"];
            let (name, second) = match self.page {
                Page::Devices => (
                    self.name(r),
                    ep["host"]
                        .as_str()
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| format!("ID  {}", short(val(r, "device")))),
                ),
                Page::Plans => (
                    r["group"].as_str().unwrap_or_else(|| self.name(r)),
                    format!(
                        "{}  ·  {}",
                        r["policy"].as_str().unwrap_or("Mock"),
                        short(key)
                    ),
                ),
                _ => (
                    self.name(r),
                    format!(
                        "{}  ·  {}",
                        short(key),
                        r["group"].as_str().unwrap_or("単一端末")
                    ),
                ),
            };
            let entry = selectable(format!("r-{key}"), Action::Select(key.to_string()), cx)
                .w_full()
                .h(px(if compact { 66. } else { 76. }))
                .flex_shrink_0()
                .px(px(row_pad))
                .rounded(px(10.))
                .bg(rgb(if active { TINT } else { WHITE }))
                .hover(move |s| s.bg(rgb(if active { 0xe3edff } else { 0xf7f9fd })))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap_3()
                        .when(!compact, |d| {
                            d.child(
                                row()
                                    .size(px(36.))
                                    .flex_shrink_0()
                                    .bg(rgb(if active { WHITE } else { BG }))
                                    .rounded(px(10.))
                                    .justify_center()
                                    .child(icon(
                                        if self.page == Page::Plans {
                                            I::FileText
                                        } else {
                                            I::Monitor
                                        },
                                        if active { BLUE } else { SUB },
                                    )),
                            )
                        })
                        .child(
                            col()
                                .flex_1()
                                .gap_1()
                                .child(
                                    text(name.to_owned(), 14., if active { BLUE } else { INK })
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .truncate(),
                                )
                                .child(sub(second).truncate()),
                        ),
                )
                .when(wide, |d| d.child(sub(stamp(&r["utc"])).w(px(156.))))
                .child(
                    row()
                        .justify_between()
                        .w(px(status_width))
                        .child(badge(label, c).when(active && c == BLUE, |d| d.bg(rgb(WHITE))))
                        .when(active && !compact, |d| d.child(icon(I::ChevronRight, BLUE))),
                );
            list = list.child(entry);
        }
        if rows.is_empty() {
            list = list.child(
                col()
                    .flex_1()
                    .justify_center()
                    .p_6()
                    .gap_3()
                    .items_center()
                    .child(Icon::new(I::Monitor).large().text_color(rgb(SUB)))
                    .child(title(if !self.disconnected.is_empty() {
                        "接続を確認してください"
                    } else if !online {
                        "管理情報を取得中"
                    } else if !query.is_empty() {
                        "検索条件に一致する項目がありません"
                    } else if self.manual_only {
                        "手動確認待ちの端末はありません"
                    } else {
                        "表示する項目はありません"
                    }))
                    .child(sub(if !query.is_empty() {
                        "検索語を変えるか、検索欄を空にしてください。"
                    } else if self.page == Page::Devices {
                        "端末の登録には管理 CLI の device add を使用します。"
                    } else if self.manual_only {
                        "通信断や一時停止中の端末は「全件に戻る」で確認できます。"
                    } else if self.page == Page::History {
                        "ジョブが終了すると、ここに結果が表示されます。"
                    } else {
                        "端末一覧で対象を選択し、更新計画を確認できます。"
                    })),
            );
        }
        table = table
            .when(!rows.is_empty(), |d| d.child(headers))
            .child(list.overflow_y_scrollbar());
        if !matches!(self.page, Page::Devices | Page::Jobs)
            && (self.offset > 0 || self.data["more"] == true)
        {
            table = table.child(
                row()
                    .p_2()
                    .justify_between()
                    .child(
                        button("前へ", Action::Offset(self.offset.saturating_sub(100)), cx)
                            .disabled(self.offset == 0),
                    )
                    .child(sub(format!("{} ページ", self.offset / 100 + 1)))
                    .child(
                        button("次へ", Action::Offset(self.offset + 100), cx)
                            .disabled(self.data["more"] != true),
                    ),
            );
        }
        let detail = card()
            .w(px(if compact { 344. } else { 432. }))
            .flex_shrink_0()
            .child(
                col()
                    .id(SharedString::from(format!(
                        "detail-{}-{:?}",
                        self.selected,
                        std::mem::discriminant(&self.panel)
                    )))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(if let Some(r) = current {
                        self.panel(r, compact, wide, cx)
                    } else {
                        col().p_5().child(sub("一覧から項目を選択してください。"))
                    })
                    .overflow_y_scrollbar(),
            );
        body = body.child(
            div()
                .flex()
                .gap(px(if compact { 14. } else { 22. }))
                .flex_1()
                .min_h_0()
                .child(table)
                .when(!rows.is_empty(), |d| d.child(detail)),
        );
        let footer = row()
            .px(px(pad))
            .h(px(if compact { 36. } else { 46. }))
            .flex_shrink_0()
            .child(dot(if online { GREEN } else { SUB }))
            .child(sub(if online {
                "管理 DB 接続済み"
            } else {
                "未接続"
            }))
            .child(
                sub(self.api.path.to_string_lossy().into_owned())
                    .ml_3()
                    .flex_1()
                    .truncate(),
            )
            .child(sub("5 秒ごとに再読込"));
        col()
            .size_full()
            .bg(rgb(BG))
            .text_color(rgb(INK))
            .text_size(px(14.))
            .child(bar)
            .child(body)
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::{manual_step, plan_id, when};
    #[test]
    fn manual_queue_excludes_blocked_devices_and_keeps_restore_steps() {
        let mut r = json!({"active":true,"state":"awaiting_maintenance","wave":1,"released":0});
        assert!(manual_step(&r).is_none());
        r["released"] = json!(1);
        assert!(manual_step(&r).is_some());
        r["stop"] = json!("operator");
        assert!(manual_step(&r).is_none());
        r["state"] = json!("awaiting_protection_restore");
        r["maintenance_mode"] = json!(true);
        assert!(manual_step(&r).unwrap().contains("保存"));
        r["state"] = json!("awaiting_restored_boot");
        assert!(manual_step(&r).is_some());
        for (field, value) in [
            ("paused", json!(true)),
            ("offline_since", json!(42)),
            ("active", json!(false)),
            ("state", json!("installing")),
        ] {
            let mut unavailable = r.clone();
            unavailable[field] = value;
            assert!(manual_step(&unavailable).is_none());
        }
    }
    use serde_json::json;
    #[test]
    fn wave_and_failure_status_precede_manual_gate() {
        let mut row = json!({"state":"awaiting_maintenance","plan":"p","rollout":"fleet","wave":1,"released":0});
        assert_eq!(plan_id(&row), "fleet");
        assert_eq!(when(&row).0, "Wave 待ち");
        row["released"] = json!(1);
        assert_eq!(when(&row).0, "モード確認待ち");
        row["stop"] = json!("operator");
        assert_eq!(when(&row).0, "配信停止");
        row["state"] = json!("needs_attention");
        assert_eq!(when(&row).0, "要調査");
    }
}

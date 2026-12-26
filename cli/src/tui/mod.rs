//! The full-screen interface: `spine` with no command, at a terminal.
//!
//! It signs in, opens the interactive Projects -> Experiences workspace, lists slash
//! commands as they are typed, runs `spine` commands with their output in a transcript,
//! and opens the live Braille training dashboard for active experiences.

mod app;
mod board;
mod jobs;
mod lists;
mod logo;
mod palette;
mod theme;
mod usage;
mod view;
mod watch;
mod workspace;

use std::io;
use std::time::Duration;

use ratatui::crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyEventKind,
};
use ratatui::crossterm::execute;
use ratatui::DefaultTerminal;

use crate::config::Settings;
use crate::error::{CliError, Result};

pub use app::App;
pub(crate) use board::{ansi, dress, fits, grid, state_sign, Figure, Rows, Top};
pub use theme::Theme;
pub(crate) use watch::{
    adaptive_phase_label, fmt_compact_count, fmt_duration_compact, fmt_latency_ms, fmt_rate,
    fmt_score, fmt_signed, plain_stage_rail, TrainingMetrics,
};

pub fn run(settings: Settings, accept_terms: bool) -> Result<()> {
    if !crate::consent::is_accepted(&settings)
        && (accept_terms || crate::consent::env_accepts_current(&settings))
    {
        crate::consent::record_acceptance(&settings)?;
        if let Ok(Some(cred)) = settings.resolve_credential() {
            jobs::sync_legal_consent(settings.clone(), cred.key, "tui");
        }
    }
    let theme = Theme::detect();
    let mut app = App::new(settings);
    if !matches!(app.screen, app::Screen::Consent(_)) {
        app.start_auto_update();
    }
    // `init` also restores the terminal if anything panics.
    let mut terminal = ratatui::init();
    let _ = execute!(io::stdout(), EnableBracketedPaste);
    let result = event_loop(&mut terminal, &mut app, &theme);
    app.shutdown();
    let _ = execute!(io::stdout(), DisableBracketedPaste);
    ratatui::restore();
    result.map_err(|error| CliError::new(format!("The terminal stopped answering: {error}")))?;
    if app.declined_consent {
        crate::output::note(crate::consent::DECLINED_MESSAGE);
        return Err(CliError {
            message: String::new(),
            details: None,
            exit_code: crate::error::EXIT_FAILURE,
        });
    }
    Ok(())
}

fn event_loop(terminal: &mut DefaultTerminal, app: &mut App, theme: &Theme) -> io::Result<()> {
    while !app.quit {
        app.pump();
        let size = terminal.size()?;
        app.width = size.width;
        terminal.draw(|frame| view::draw(frame, app, theme))?;
        let poll_ms = app.poll_interval_ms();
        if event::poll(Duration::from_millis(poll_ms))? {
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => app.key(key),
                Event::Paste(text) => app.paste(&text),
                _ => {}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod showcase_export {
    use super::*;
    use crate::commands::usage::TokenUsageReport;
    use app::{Item, Screen, Tone};
    use jobs::Profile;
    use ratatui::backend::TestBackend;
    use ratatui::style::{Color, Modifier};
    use ratatui::Terminal;
    use serde_json::{json, Value};
    use time::{Duration as TimeDuration, OffsetDateTime};
    use usage::UsageState;
    use watch::WatchState;
    use workspace::WorkspaceState;

    fn color_rgb(c: Color) -> Option<[u8; 3]> {
        match c {
            Color::Rgb(r, g, b) => Some([r, g, b]),
            _ => None,
        }
    }

    fn dump_frame(
        cols: u16,
        rows: u16,
        delay_ms: u32,
        tag: Option<&str>,
        draw_fn: impl FnOnce(&mut ratatui::Frame),
    ) -> Value {
        let mut terminal = Terminal::new(TestBackend::new(cols, rows)).unwrap();
        terminal.draw(draw_fn).unwrap();
        let buf = terminal.backend().buffer();
        let mut out_rows = Vec::with_capacity(rows as usize);
        for y in 0..rows {
            let mut row = Vec::with_capacity(cols as usize);
            for x in 0..cols {
                let cell = &buf[(x, y)];
                let fg = color_rgb(cell.fg);
                let bg = color_rgb(cell.bg);
                let bold = cell.modifier.contains(Modifier::BOLD);
                row.push(json!([cell.symbol(), fg, bg, bold]));
            }
            out_rows.push(Value::Array(row));
        }
        json!({
            "cols": cols,
            "rows": rows,
            "delay_ms": delay_ms,
            "tag": tag,
            "cells": out_rows,
        })
    }

    fn ago_iso(now: OffsetDateTime, mins: i64) -> String {
        let ts = now - TimeDuration::minutes(mins);
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
            ts.year(),
            u8::from(ts.month()),
            ts.day(),
            ts.hour(),
            ts.minute(),
            ts.second()
        )
    }

    fn showcase_usage_json(now: OffsetDateTime) -> Value {
        let mut daily = Vec::new();
        let totals_seq: [(u64, u64, u64); 14] = [
            (28_400, 8_200, 48),
            (34_100, 11_400, 62),
            (19_800, 6_500, 39),
            (46_200, 14_900, 88),
            (52_900, 17_200, 104),
            (38_600, 12_800, 74),
            (61_500, 21_400, 126),
            (48_200, 15_600, 94),
            (54_800, 18_900, 112),
            (63_400, 22_100, 134),
            (49_600, 16_800, 102),
            (72_100, 26_400, 158),
            (68_900, 23_800, 148),
            (84_200, 24_600, 142),
        ];
        for (idx, (total, serving, reqs)) in totals_seq.iter().enumerate() {
            let day = (now - TimeDuration::days((13 - idx) as i64)).date();
            let date_str = format!(
                "{:04}-{:02}-{:02}",
                day.year(),
                u8::from(day.month()),
                day.day()
            );
            let training = total.saturating_sub(*serving);
            let prompt = (*total * 66) / 100;
            let completion = total.saturating_sub(prompt);
            daily.push(json!({
                "date": date_str,
                "total_tokens": total,
                "prompt_tokens": prompt,
                "completion_tokens": completion,
                "serving_tokens": serving,
                "training_tokens": training,
                "serving_requests": reqs,
            }));
        }
        json!({
            "organization_id": "org-cerebellar-demo",
            "window_days": 14,
            "totals": {
                "all_time_tokens": 1_248_500,
                "today_tokens": 84_200,
                "week_tokens": 412_900,
                "serving_tokens": 318_400,
                "serving_today_tokens": 24_600,
                "serving_week_tokens": 148_200,
                "training_tokens": 930_100,
                "training_today_tokens": 59_600,
                "training_week_tokens": 264_700,
                "serving_requests_all_time": 2_340,
                "serving_requests_today": 142,
                "serving_requests_week": 890,
            },
            "daily": daily,
            "by_experience": [
                {
                    "experience_id": "22222222-2222-4222-8222-222222222201",
                    "experience_name": "Lean 4 Multi-Step Proof Planner",
                    "served": true,
                    "updated_at": ago_iso(now, 2),
                    "total_tokens": 468_200,
                    "serving_tokens": 112_400,
                    "serving_requests": 842,
                    "last_used_at": ago_iso(now, 2),
                },
                {
                    "experience_id": "22222222-2222-4222-8222-222222222202",
                    "experience_name": "MiniF2F Proof Search",
                    "served": true,
                    "updated_at": ago_iso(now, 6),
                    "total_tokens": 392_100,
                    "serving_tokens": 148_600,
                    "serving_requests": 1_094,
                    "last_used_at": ago_iso(now, 6),
                },
                {
                    "experience_id": "22222222-2222-4222-8222-222222222203",
                    "experience_name": "Inequality Tactic Router",
                    "served": true,
                    "updated_at": ago_iso(now, 18),
                    "total_tokens": 218_400,
                    "serving_tokens": 57_400,
                    "serving_requests": 404,
                    "last_used_at": ago_iso(now, 18),
                },
                {
                    "experience_id": "22222222-2222-4222-8222-222222222204",
                    "experience_name": "Algebra Lemma Planner",
                    "served": false,
                    "updated_at": ago_iso(now, 95),
                    "total_tokens": 169_800,
                    "serving_tokens": 0,
                    "serving_requests": 0,
                    "last_used_at": ago_iso(now, 95),
                },
            ],
        })
    }

    fn training_payload(now: OffsetDateTime, step: u64, finished: bool) -> Value {
        let total_steps = 96u64;
        let total_rounds = 12u64;
        let round = ((step * total_rounds) / total_steps)
            .max(1)
            .min(total_rounds);
        let base = 1.84_f64;
        let mut points = Vec::new();
        let mut checkpoints = Vec::new();
        let mut best_score = f64::NEG_INFINITY;
        let mut best_step = 0u64;
        let mut best_round = 1u64;

        let mut s = 4u64;
        let mut score_at_48 = 0.0_f64;
        let mut score_at_80 = 0.0_f64;
        while s <= step {
            let t = s as f64 / total_steps as f64;
            // S-curve starting well below baseline (1.03), crossing 1.84 right at iter 24
            // (round 3), and converging cleanly at 4.25 (+2.41 vs baseline).
            let raw_curve = 0.96 + 3.49 * (1.0 - (-2.85 * t.powf(1.55)).exp());
            let ripple = if s >= total_steps {
                0.0
            } else {
                ((s as f64 * 0.25).sin() * 0.07 + (s as f64 * 0.13).cos() * 0.03) * (1.0 - 0.75 * t)
            };
            let policy = ((raw_curve + ripple).min(4.25) * 100.0).round() / 100.0;
            let selection = ((policy - 0.19 * (1.0 - 0.25 * t)) * 100.0).round() / 100.0;
            let diff = ((policy - base) * 100.0).round() / 100.0;
            let eps = (340.0 + 78.0 * t + (s as f64 * 0.31).sin() * 11.0).round();
            let r = ((s * total_rounds) / total_steps).max(1).min(total_rounds);
            if s == 48 {
                score_at_48 = policy;
            }
            if s == 80 {
                score_at_80 = policy;
            }
            points.push(json!({
                "step": s,
                "round": r,
                "elapsed_seconds": s as f64 * 5.2,
                "policy_score": policy,
                "selection_score": selection,
                "baseline_score": base,
                "difference": diff,
                "episodes_per_sec": eps,
            }));
            if policy > best_score {
                best_score = policy;
                best_step = s;
                best_round = r;
            }
            if s.is_multiple_of(16) || (finished && s == total_steps) {
                checkpoints.push(json!({
                    "name": format!("round-{r:02}"),
                    "round": r,
                    "step": s,
                    "score": policy,
                    "difference": diff,
                    "best": false,
                }));
            }
            s += 4;
        }
        if let Some((idx, _)) = checkpoints.iter().enumerate().max_by(|(_, a), (_, b)| {
            a["score"]
                .as_f64()
                .unwrap_or(f64::NEG_INFINITY)
                .total_cmp(&b["score"].as_f64().unwrap_or(f64::NEG_INFINITY))
        }) {
            checkpoints[idx]["best"] = json!(true);
        }

        let mut events = vec![json!({
            "elapsed_seconds": 4.0,
            "kind": "stage",
            "message": "Started learning from 240 imported Lean 4 theorem traces.",
        })];
        if step >= 24 {
            events.push(json!({
                "elapsed_seconds": 124.0,
                "kind": "eval",
                "message": "Eval round 3: crossed 1.84 current approach · ahead of current",
            }));
        }
        if step >= 48 {
            let d48 = ((score_at_48 - base) * 100.0).round() / 100.0;
            events.push(json!({
                "elapsed_seconds": 250.0,
                "kind": "eval",
                "message": format!("Eval round 6: {score_at_48:.2} (+{d48:.2} vs current) · new best"),
            }));
        }
        if step >= 80 {
            let d80 = ((score_at_80 - base) * 100.0).round() / 100.0;
            events.push(json!({
                "elapsed_seconds": 416.0,
                "kind": "eval",
                "message": format!("Eval round 10: {score_at_80:.2} (+{d80:.2} vs current) · new best"),
            }));
        }
        let best_diff = ((best_score - base) * 100.0).round() / 100.0;
        if finished {
            events.push(json!({
                "elapsed_seconds": 502.0,
                "kind": "stage",
                "message": format!("New test cases (+{best_diff:.2} vs current) · serving live at 0.14 ms"),
            }));
        }

        let pct = if finished {
            100
        } else {
            (step * 100 / total_steps).min(99)
        };
        let episodes = step * 2_304;
        let elapsed = step as f64 * 5.2 + if finished { 8.0 } else { 0.0 };
        let eta = if finished {
            0.0
        } else {
            (total_steps.saturating_sub(step) as f64) * 5.2
        };

        json!({
            "experience_id": "22222222-2222-4222-8222-222222222201",
            "project_id": "p-math",
            "project_slug": "formal-math",
            "name": "Lean 4 Multi-Step Proof Planner",
            "stage": if finished { "ready" } else { "training" },
            "progress_percent": pct,
            "summary": if finished {
                format!("Beats your current approach by +{best_diff:.2} on new test cases and serves live at 0.14 ms.")
            } else {
                "Learning round in progress on 240 Lean 4 olympiad theorems.".to_string()
            },
            "started_at": ago_iso(now, 11),
            "updated_at": ago_iso(now, if finished { 1 } else { 2 }),
            "serving": {
                "live": finished,
                "status": if finished { "live" } else { "off" },
                "decisions_count": if finished { 1842 } else { 0 },
                "latency_ms": if finished { json!(0.14) } else { Value::Null },
            },
            "improvement": {
                "verdict": "improved",
                "headline": format!("Beats your current approach by +{best_diff:.2} on new test cases."),
            },
            "training": {
                "round": round,
                "total_rounds": total_rounds,
                "step": step,
                "total_steps": total_steps,
                "episodes": episodes,
                "beats_baseline": best_diff > 0.0,
                "elapsed_seconds": elapsed,
                "eta_seconds": eta,
                "actors": 128,
                "episodes_per_sec": if finished { 412.0 } else { 398.0 },
                "best": {
                    "round": best_round,
                    "step": best_step,
                    "score": best_score,
                    "difference": best_diff,
                },
                "points": points,
                "checkpoints": checkpoints,
                "events": events,
                "learned": [
                    "Decomposing olympiad inequalities into AM-GM and Cauchy subgoals lifted proof closure by +18.4%.",
                    "Early lemma pruning cut dead-end tactic branches by 31% without losing recall.",
                ],
            },
        })
    }

    #[test]
    #[ignore = "exports showcase TUI buffers when SPINE_EXPORT_SHOWCASE is set"]
    fn export_showcase_frames() {
        let out_path = std::env::var("SPINE_EXPORT_SHOWCASE")
            .expect("set SPINE_EXPORT_SHOWCASE=/path/to/frames.json");
        let theme = Theme::truecolor();
        let cols: u16 = 114;
        let rows: u16 = 32;
        let now = OffsetDateTime::now_utc();
        let usage_report = TokenUsageReport::from_value(&showcase_usage_json(now));
        let spinners = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

        let mut frames: Vec<Value> = Vec::new();

        // Act 1: Workspace Overview + Live Serving List + Last Updated + Token Usage
        let mut ws = WorkspaceState::new();
        ws.apply_loaded_with_usage(
            vec![
                json!({"project_id": "p-math", "slug": "formal-math", "name": "Formal Math", "experience_count": 3}),
                json!({"project_id": "p-cas", "slug": "symbolic-cas", "name": "Symbolic CAS", "experience_count": 2}),
                json!({"project_id": "p-bench", "slug": "theorem-bench", "name": "Theorem Bench", "experience_count": 2}),
            ],
            vec![
                json!({
                    "experience_id": "22222222-2222-4222-8222-222222222201",
                    "project_id": "p-math",
                    "name": "Lean 4 Multi-Step Proof Planner",
                    "stage": "training",
                    "served": false,
                    "summary": "Learning round 10/12 on Lean 4 theorems.",
                    "updated_at": ago_iso(now, 2),
                }),
                json!({
                    "experience_id": "22222222-2222-4222-8222-222222222202",
                    "project_id": "p-math",
                    "name": "MiniF2F Proof Search",
                    "stage": "ready",
                    "served": true,
                    "summary": "Serving live with +22.4% closure gain.",
                    "updated_at": ago_iso(now, 6),
                }),
                json!({
                    "experience_id": "22222222-2222-4222-8222-222222222204",
                    "project_id": "p-math",
                    "name": "Algebra Lemma Planner",
                    "stage": "ready",
                    "served": false,
                    "summary": "This round of learning is done and a new version is ready to go live.",
                    "updated_at": ago_iso(now, 95),
                }),
                json!({
                    "experience_id": "22222222-2222-4222-8222-222222222203",
                    "project_id": "p-cas",
                    "name": "Inequality Tactic Router",
                    "stage": "ready",
                    "served": true,
                    "summary": "Serving live.",
                    "updated_at": ago_iso(now, 18),
                }),
                json!({
                    "experience_id": "22222222-2222-4222-8222-222222222205",
                    "project_id": "p-cas",
                    "name": "Groebner Basis Orderer",
                    "stage": "ready",
                    "served": false,
                    "summary": "Model ready.",
                    "updated_at": ago_iso(now, 180),
                }),
                json!({
                    "experience_id": "22222222-2222-4222-8222-222222222206",
                    "project_id": "p-bench",
                    "name": "Putnam Hint Ranker",
                    "stage": "ready",
                    "served": false,
                    "summary": "Model ready.",
                    "updated_at": ago_iso(now, 300),
                }),
                json!({
                    "experience_id": "22222222-2222-4222-8222-222222222207",
                    "project_id": "p-bench",
                    "name": "Premise Relevance Scorer",
                    "stage": "paused",
                    "served": false,
                    "summary": "Paused by user.",
                    "updated_at": ago_iso(now, 720),
                }),
            ],
            Some(usage_report.clone()),
        );
        ws.focus = workspace::Focus::Experiences;
        ws.apply_experience_loaded(
            "22222222-2222-4222-8222-222222222201",
            training_payload(now, 80, false),
            vec![json!({
                "update_id": "u1",
                "seq": 2,
                "kind": "data",
                "message": "Imported 240 scored proof traces from cerebellar-bench/lean4-formal-math",
                "created_at": ago_iso(now, 14),
            })],
        );

        for i in 0..5usize {
            let sp = spinners[i % spinners.len()];
            let delay = if i == 4 { 1100 } else { 520 };
            let tag = if i == 0 {
                Some("01-workspace-overview")
            } else {
                None
            };
            frames.push(dump_frame(cols, rows, delay, tag, |f| {
                workspace::draw(f, &ws, &theme, sp, None);
            }));
        }

        // Act 2: Upgraded Smooth Training Watch Dashboard (below baseline -> superhuman crossover -> live)
        let steps: [(u64, bool, u32, Option<&str>); 11] = [
            (12, false, 540, Some("02a-below-baseline")),
            (20, false, 460, None),
            (28, false, 460, None),
            (40, false, 420, None),
            (52, false, 520, Some("02-training-live")),
            (64, false, 420, None),
            (76, false, 420, None),
            (88, false, 420, None),
            (96, false, 500, None),
            (96, true, 1600, Some("03-training-complete")),
            (96, true, 1100, None),
        ];
        for (i, (step, done, delay, tag)) in steps.iter().enumerate() {
            let mut watch =
                WatchState::new(1, "22222222-2222-4222-8222-222222222201".into(), false);
            watch.token_summary = Some((
                usage_report.totals.today_tokens,
                usage_report.totals.week_tokens,
            ));
            watch.update_experience(training_payload(now, *step, *done), Some(vec![]));
            watch.ended = *done;
            let sp = spinners[(i + 2) % spinners.len()];
            frames.push(dump_frame(cols, rows, *delay, *tag, |f| {
                watch::draw(f, &watch, &theme, sp);
            }));
        }

        // Act 3: Clean Welcome Card + Live Serving (`decide` & `ask`)
        let dir = tempfile::tempdir().unwrap();
        let creds = dir.path().join("credentials.json");
        let settings = Settings::from_lookup(
            |name| match name {
                "SPINE_CREDENTIALS_FILE" => Some(creds.display().to_string()),
                "SPINE_BASE_URL" => Some("http://127.0.0.1:9".into()),
                _ => None,
            },
            None,
        );
        let mut app = App::new(settings);
        app.key = Some("demo-key".into());
        app.cwd = "~/research/formal-math".into();
        app.screen = Screen::Home;
        app.profile = Some(Profile {
            email: "ada@cerebellar.si".into(),
            organization: "Cerebellar Lab".into(),
            org_kind: Some("organization".into()),
            org_role: Some("owner".into()),
            balance: Some("$240.00".into()),
            projects: Some(3),
            experiences: Some(7),
            experiences_live: Some(3),
            experiences_learning: Some(0),
            experiences_needs_input: Some(0),
        });
        app.items = vec![
            Item::Typed(
                "spine decide lean4-proof-planner --state '{\"goal\":\"a^2+b^2>=2ab\",\"depth\":2}'"
                    .into(),
            ),
            Item::Line(
                Tone::Done,
                "action: {\"tactic\": \"nlinarith\", \"lemma\": \"sq_nonneg\"}  ·  confidence 96.4%  ·  0.14 ms"
                    .into(),
            ),
            Item::Typed(
                "spine ask lean4-proof-planner \"Best first step for symmetric 3-var olympiad inequality?\""
                    .into(),
            ),
            Item::Line(
                Tone::Out,
                "Normalize with a+b+c=1, apply AM-GM on pairwise terms, then close the polynomial remainder with nlinarith (94.2% confidence)."
                    .into(),
            ),
            Item::Line(
                Tone::Note,
                "Serving usage recorded · +1,840 tokens (2 requests)  ·  run /usage for breakdown"
                    .into(),
            ),
        ];

        for (i, delay) in [900u32, 1600].iter().enumerate() {
            let tag = if i == 1 {
                Some("04-live-serving")
            } else {
                None
            };
            frames.push(dump_frame(cols, rows, *delay, tag, |f| {
                view::draw(f, &app, &theme);
            }));
        }

        // Act 4: Interactive `/usage` Token Usage Screen (Today, 7d, All-time, Day-by-Day Chart, By Experience)
        let mut usage_state = UsageState::new(14, true);
        usage_state.apply_loaded(usage_report.clone());
        for (i, delay) in [900u32, 2200].iter().enumerate() {
            let tag = if i == 1 { Some("05-token-usage") } else { None };
            frames.push(dump_frame(cols, rows, *delay, tag, |f| {
                usage::draw(f, &usage_state, &theme, "⠋", None);
            }));
        }

        std::fs::write(&out_path, serde_json::to_string(&frames).unwrap()).unwrap();
        println!("Exported {} frames to {}", frames.len(), out_path);
    }

    #[test]
    #[ignore = "exports the sign-in screen when SPINE_EXPORT_SIGN_IN is set"]
    fn export_sign_in_screen() {
        let out_path = std::env::var("SPINE_EXPORT_SIGN_IN")
            .expect("set SPINE_EXPORT_SIGN_IN=/path/to/frame.json");
        let dir = tempfile::tempdir().unwrap();
        let creds = dir.path().join("credentials.json");
        let settings = Settings::from_lookup(
            |name| match name {
                "SPINE_CREDENTIALS_FILE" => Some(creds.display().to_string()),
                "SPINE_BASE_URL" => Some("http://127.0.0.1:9".into()),
                "SPINE_ACCEPT_TERMS" => Some(crate::consent::LEGAL_POLICY_VERSION.into()),
                _ => None,
            },
            None,
        );
        let app = App::new(settings);
        let theme = Theme::truecolor();
        let frame = dump_frame(115, 32, 0, Some("sign-in"), |f| view::draw(f, &app, &theme));
        std::fs::write(&out_path, serde_json::to_string(&[frame]).unwrap()).unwrap();
    }
}

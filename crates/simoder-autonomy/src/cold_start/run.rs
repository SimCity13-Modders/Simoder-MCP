//! Focused helpers split from the parent module.

use super::*;
/// Run one cold-start attempt and return its complete machine-readable report.
pub fn run(options: &ColdStartOptions) -> ColdStartReport {
    let started_at_unix_ms = now_unix_ms();
    let started = Instant::now();
    let mut notes = vec![
        "foreground, cursor and input ticks are sampled read-only; no desktop capture, activation call or input injection is used".to_owned(),
        "a foreground window change during the launch attempt makes the activation unqualified instead of a success".to_owned(),
    ];
    let endpoint = match LoopbackEndpoint::new(&options.endpoint_url, options.token_file.clone()) {
        Ok(endpoint) => endpoint,
        Err(detail) => {
            return invalid_endpoint_report(options, &mut notes, detail, started_at_unix_ms);
        }
    };
    let mut endpoint_report = EndpointReport {
        url: endpoint.url.clone(),
        token_file: endpoint.token_file.display().to_string(),
        token_present: endpoint.bearer_token().is_ok(),
        ready: false,
        state: "not-probed".into(),
        detail: "the endpoint was not probed".into(),
        tool_count: None,
        attempts: 0,
        probe_history: Vec::new(),
    };
    let mut launch = LaunchReport {
        requested: false,
        uri: None,
        shell_code: None,
        error: None,
        requested_at_unix_ms: None,
    };
    run_platform(
        options,
        &endpoint,
        &mut endpoint_report,
        &mut launch,
        &mut notes,
        started,
        started_at_unix_ms,
    )
}

/// Build the report for an invalid endpoint configuration without touching the game.
pub(super) fn invalid_endpoint_report(
    options: &ColdStartOptions,
    notes: &mut [String],
    detail: String,
    started_at_unix_ms: u64,
) -> ColdStartReport {
    let sample = ActivationSnapshot {
        foreground: None,
        cursor: CursorSnapshot { x: 0, y: 0 },
        last_input_tick: 0,
    };
    ColdStartReport {
        schema_version: REPORT_SCHEMA_VERSION,
        outcome: "blocked".into(),
        blocked_reason: Some("invalid-endpoint".into()),
        blocked_detail: Some(detail.clone()),
        started_at_unix_ms,
        finished_at_unix_ms: now_unix_ms(),
        waited_ms: 0,
        endpoint: EndpointReport {
            url: options.endpoint_url.clone(),
            token_file: options.token_file.display().to_string(),
            token_present: false,
            ready: false,
            state: "invalid-endpoint".into(),
            detail,
            tool_count: None,
            attempts: 0,
            probe_history: Vec::new(),
        },
        launch: LaunchReport {
            requested: false,
            uri: None,
            shell_code: None,
            error: None,
            requested_at_unix_ms: None,
        },
        activation: ActivationReport {
            foreground_before: sample.foreground.clone(),
            foreground_after: sample.foreground,
            cursor_before: sample.cursor,
            cursor_after: sample.cursor,
            last_input_tick_before: sample.last_input_tick,
            last_input_tick_after: sample.last_input_tick,
            focus_events: Vec::new(),
            qualified: true,
            unqualified_reason: None,
        },
        processes: Vec::new(),
        windows: Vec::new(),
        notes: notes.to_vec(),
    }
}

pub(super) fn run_platform(
    options: &ColdStartOptions,
    endpoint: &LoopbackEndpoint,
    endpoint_report: &mut EndpointReport,
    launch: &mut LaunchReport,
    notes: &mut Vec<String>,
    started: Instant,
    started_at_unix_ms: u64,
) -> ColdStartReport {
    use super::platform as native;

    let before = native::sample();
    let mut last_foreground = before.foreground.clone();
    let mut focus_events: Vec<FocusEvent> = Vec::new();
    let deadline = started + options.timeout;
    let mut last_probe;
    let mut game = native::notable_processes(options).0;

    loop {
        last_probe = endpoint.probe();
        endpoint_report.attempts += 1;
        if endpoint_report.probe_history.len() < 64 {
            endpoint_report.probe_history.push(format!(
                "attempt {}: {} - {}",
                endpoint_report.attempts,
                last_probe.state(),
                last_probe.detail()
            ));
        }
        if last_probe.is_ready() {
            break;
        }
        if options.launch && !launch.requested && game.is_none() && launch.error.is_none() {
            launch.requested = true;
            launch.uri = Some(options.launch_uri.clone());
            launch.requested_at_unix_ms = Some(now_unix_ms());
            match native::launch(&options.launch_uri) {
                Ok(code) => launch.shell_code = Some(code),
                Err(error) => launch.error = Some(error),
            }
            notes.push("the EA superlink was requested; ShellExecuteW success only proves the shell accepted the request".to_owned());
        }
        let sample = native::sample();
        if sample.foreground.as_ref().map(|window| window.handle)
            != last_foreground.as_ref().map(|window| window.handle)
        {
            if let Some(window) = &sample.foreground {
                focus_events.push(FocusEvent {
                    at_elapsed_ms: started.elapsed().as_millis() as u64,
                    process_id: window.process_id,
                    process_name: native::image_name(window.process_id),
                    title: window.title.clone(),
                });
            }
            last_foreground = sample.foreground.clone();
        }
        game = native::notable_processes(options).0;
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(options.poll_interval);
    }

    let after = native::sample();
    let (game_process, launcher_processes) = native::notable_processes(options);
    let game_windows = native::game_windows(&game_process);
    let foreground_title = after.foreground.as_ref().map(|window| window.title.clone());
    let foreground_process = after
        .foreground
        .as_ref()
        .and_then(|window| native::image_name(window.process_id));
    let token_present = endpoint.bearer_token().is_ok();
    endpoint_report.token_present = token_present;
    endpoint_report.ready = last_probe.is_ready();
    endpoint_report.state = last_probe.state().to_owned();
    endpoint_report.detail = last_probe.detail();
    if let ProbeOutcome::Ready { tool_count, .. } = &last_probe {
        endpoint_report.tool_count = Some(*tool_count);
    }

    // Activation qualification: any foreground change after a requested launch is unqualified.
    let foreground_changed = before.foreground.as_ref().map(|window| window.handle)
        != after.foreground.as_ref().map(|window| window.handle);
    let mut unqualified_reason = None;
    if launch.requested {
        let activation_focus = focus_events.iter().any(|event| {
            native::is_game_process(event.process_name.as_deref())
                || native::is_launcher_process(event.process_name.as_deref())
        }) || native::is_game_process(foreground_process.as_deref())
            || native::is_launcher_process(foreground_process.as_deref());
        if activation_focus {
            unqualified_reason =
                Some("the launch request made EA App or SimCity take the foreground".to_owned());
        } else if foreground_changed {
            unqualified_reason =
                Some("the foreground window changed during the launch attempt".to_owned());
        }
    } else if foreground_changed {
        unqualified_reason =
            Some("the foreground window changed during endpoint observation".to_owned());
    }
    let activation = ActivationReport {
        foreground_before: before.foreground.clone(),
        foreground_after: after.foreground.clone(),
        cursor_before: before.cursor,
        cursor_after: after.cursor,
        last_input_tick_before: before.last_input_tick,
        last_input_tick_after: after.last_input_tick,
        focus_events,
        qualified: unqualified_reason.is_none(),
        unqualified_reason: unqualified_reason.clone(),
    };

    let ready = last_probe.is_ready();
    let blocked = classify_blocked(&BlockedEvidence {
        launch_error: launch.error.clone(),
        game_running: game_process.is_some(),
        launcher_processes: launcher_processes
            .iter()
            .map(|process| process.name.clone())
            .collect(),
        mcp_mod_installed: options.mod_dll_path().is_file(),
        token_present,
        last_probe: last_probe.clone(),
        game_window_titles: game_windows
            .iter()
            .map(|window| window.title.clone())
            .collect(),
        foreground_title,
    });
    let outcome = if ready {
        if activation.qualified {
            "ready"
        } else {
            notes.push(
                "the endpoint is ready but activation is unqualified; this cold start does not satisfy the background-acceptance criterion".to_owned(),
            );
            "unqualified"
        }
    } else {
        "blocked"
    };
    let mut processes: Vec<ProcessSnapshot> = game_process.into_iter().collect();
    processes.extend(launcher_processes);
    let mut reported_windows = game_windows;
    if let Some(window) = after.foreground.clone()
        && !reported_windows
            .iter()
            .any(|observed| observed.foreground && observed.process_id == window.process_id)
    {
        reported_windows.push(WindowObservation {
            process_id: window.process_id,
            title: window.title,
            visible: true,
            minimized: false,
            foreground: true,
        });
    }
    ColdStartReport {
        schema_version: REPORT_SCHEMA_VERSION,
        outcome: outcome.into(),
        blocked_reason: (!ready).then(|| blocked.reason.clone()),
        blocked_detail: (!ready).then(|| blocked.detail.clone()),
        started_at_unix_ms,
        finished_at_unix_ms: now_unix_ms(),
        waited_ms: started.elapsed().as_millis() as u64,
        endpoint: endpoint_report.clone(),
        launch: launch.clone(),
        activation,
        processes,
        windows: reported_windows,
        notes: notes.clone(),
    }
}

/// Exit code for one report: `0` ready, `2` blocked, `3` unqualified.
pub fn exit_code(report: &ColdStartReport) -> i32 {
    match report.outcome.as_str() {
        "ready" => 0,
        "unqualified" => 3,
        _ => 2,
    }
}

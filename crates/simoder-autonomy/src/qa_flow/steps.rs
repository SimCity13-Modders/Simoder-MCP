//! Focused helpers split from the parent module.

use super::*;
/// Wait for the main menu; leaves an active city and enters the game from the launcher.
pub(super) fn ensure_main_menu(
    endpoint: &LoopbackEndpoint,
    timeout: Duration,
    steps: &mut Vec<String>,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let mut entered = false;
    loop {
        let current = stage(endpoint, deadline)?;
        match current.as_str() {
            "mainMenu" => {
                steps.push("startup state: mainMenu".into());
                // Let the front end finish its menu transition before a create/load request.
                sleep_ms(2500);
                return Ok(());
            }
            "launcherPlay" => {
                // Enter can fail transiently while the front end comes up; retry on every sample
                // instead of latching a failed attempt.
                let entered_now = call_read(
                    endpoint,
                    "simcity_enter_game",
                    serde_json::json!({}),
                    deadline,
                )
                .is_ok();
                if !entered || entered_now {
                    steps.push(format!("simcity_enter_game requested (ok={entered_now})"));
                    entered = true;
                }
            }
            "inCity" => {
                // Idempotent transition; if it fails transiently the outer loop retries next tick.
                let _ = call_with_deadline(
                    endpoint,
                    "simcity_return_to_menu",
                    serde_json::json!({}),
                    deadline,
                );
                steps.push("simcity_return_to_menu requested".into());
            }
            other => steps.push(format!("waiting at startup stage '{other}'")),
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "timed out waiting for mainMenu (last stage '{current}')"
            ));
        }
        sleep_ms(1500);
    }
}

/// True when the EAWebKit UI phase names the in-game HUD (for example `ingame.hud`).
pub(super) fn ui_is_ingame(phase: &str) -> bool {
    phase == "ingame" || phase.starts_with("ingame.hud")
}

/// Wait until the visible UI leaves loading/main-menu and reaches the in-game HUD.
///
/// `inCity` alone is insufficient render evidence: the loading screen and the title menu can
/// both be visible while the native city is already active. The capture is only allowed after
/// `simoder_get_ui_state` reports an `ingame*` phase.
pub(super) fn wait_ui_ingame(
    endpoint: &LoopbackEndpoint,
    timeout: Duration,
    steps: &mut Vec<String>,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let mut last_phase = String::from("unavailable");
    loop {
        if let Ok(state) = call_with_deadline(
            endpoint,
            "simoder_get_ui_state",
            serde_json::json!({}),
            deadline,
        ) && let Some(phase) = key_str(&state, "lastPhase")
        {
            last_phase = phase.clone();
            if ui_is_ingame(&phase) {
                steps.push(format!("ui phase: {phase}"));
                return Ok(());
            }
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "capture gate: UI never reached the in-game HUD (last phase '{last_phase}')"
            ));
        }
        sleep_ms(1500);
    }
}

pub(super) fn wait_in_city(
    endpoint: &LoopbackEndpoint,
    timeout: Duration,
    steps: &mut Vec<String>,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        let current = stage(endpoint, deadline)?;
        if current == "inCity" {
            steps.push("startup state: inCity".into());
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "timed out waiting for inCity (last stage '{current}')"
            ));
        }
        sleep_ms(1000);
    }
}

pub(super) fn regions(
    endpoint: &LoopbackEndpoint,
    deadline: Instant,
) -> Result<Vec<RegionRow>, String> {
    let response = call_read(
        endpoint,
        "simcity_get_regions",
        serde_json::json!({}),
        deadline,
    )?;
    let Some(array) = find_key(&response, "regions").and_then(serde_json::Value::as_array) else {
        return Err("simcity_get_regions returned no regions array".into());
    };
    let mut rows = Vec::with_capacity(array.len());
    for region in array {
        let Some(id) = key_u64(region, "id").and_then(|value| u32::try_from(value).ok()) else {
            continue;
        };
        let name = key_str(region, "name").unwrap_or_default();
        let boxes = find_key(region, "boxes")
            .and_then(serde_json::Value::as_array)
            .map(|boxes| {
                boxes
                    .iter()
                    .filter_map(|entry| {
                        let id =
                            key_u64(entry, "id").and_then(|value| u32::try_from(value).ok())?;
                        let uid =
                            key_u64(entry, "uid").and_then(|value| u32::try_from(value).ok())?;
                        let claimed = key_bool(entry, "isClaimed").unwrap_or(false);
                        Some(BoxRow { id, uid, claimed })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        rows.push(RegionRow { id, name, boxes });
    }
    Ok(rows)
}

/// Resolve a template argument (numeric key or a name/key substring) to the numeric template id.
pub(super) fn resolve_template(
    endpoint: &LoopbackEndpoint,
    query: &str,
    deadline: Instant,
) -> Result<u64, String> {
    if let Ok(id) = query.trim().parse::<u64>() {
        return Ok(id);
    }
    let response = call_read(
        endpoint,
        "simcity_get_region_templates",
        serde_json::json!({}),
        deadline,
    )?;
    let Some(array) = find_key(&response, "regionTemplates")
        .or_else(|| find_key(&response, "templates"))
        .and_then(serde_json::Value::as_array)
    else {
        return Err("simcity_get_region_templates returned no template array".into());
    };
    let mut contains_match: Option<u64> = None;
    for template in array {
        let Some(key) = key_str(template, "key").and_then(|key| key.parse::<u64>().ok()) else {
            continue;
        };
        let matches_exact = find_key(template, "key").and_then(serde_json::Value::as_str)
            == Some(query)
            || [
                "name",
                "levelNameKey",
                "levelDescriptionKey",
                "localizedName",
            ]
            .iter()
            .filter_map(|field| key_str(template, field))
            .any(|value| value.eq_ignore_ascii_case(query));
        if matches_exact {
            return Ok(key);
        }
        if contains_match.is_none()
            && [
                "name",
                "levelNameKey",
                "levelDescriptionKey",
                "localizedName",
            ]
            .iter()
            .filter_map(|field| key_str(template, field))
            .any(|value| {
                value
                    .to_ascii_lowercase()
                    .contains(&query.to_ascii_lowercase())
            })
        {
            contains_match = Some(key);
        }
    }
    contains_match.ok_or_else(|| format!("region template '{query}' not found"))
}

pub(super) fn claim_box(
    endpoint: &LoopbackEndpoint,
    region_id: u32,
    box_row: &BoxRow,
    steps: &mut Vec<String>,
    deadline: Instant,
) -> Result<(), String> {
    if box_row.claimed {
        steps.push(format!("box {} already claimed", box_row.id));
        return Ok(());
    }
    let city_name = format!("QA City {}", box_row.uid);
    let result = call_with_deadline(
        endpoint,
        "simcity_claim_city",
        serde_json::json!({"regionId": region_id, "cityId": box_row.id, "cityName": city_name}),
        deadline,
    )?;
    operation_result(&result)?;
    steps.push(format!("claimed box {} (uid {})", box_row.id, box_row.uid));
    Ok(())
}

pub(super) fn load_city(
    endpoint: &LoopbackEndpoint,
    region_id: u32,
    box_row: &BoxRow,
    steps: &mut Vec<String>,
    deadline: Instant,
) -> Result<(), String> {
    let result = call_with_deadline(
        endpoint,
        "simcity_load_city",
        serde_json::json!({"regionId": region_id, "cityId": box_row.id, "cityUid": box_row.uid}),
        deadline,
    )?;
    operation_result(&result)?;
    steps.push(format!(
        "load requested for region {region_id} box {} uid {}",
        box_row.id, box_row.uid
    ));
    Ok(())
}

pub(super) fn wait_for_region(
    endpoint: &LoopbackEndpoint,
    name: &str,
    deadline: Instant,
) -> Result<RegionRow, String> {
    loop {
        if let Some(region) = regions(endpoint, deadline)?
            .into_iter()
            .find(|region| region.name == name)
        {
            return Ok(region);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "region '{name}' did not appear in simcity_get_regions"
            ));
        }
        sleep_ms(1000);
    }
}

pub(super) fn select_box(region: &RegionRow, claim_uid: Option<u32>) -> Result<BoxRow, String> {
    let box_row = match claim_uid {
        Some(uid) => region
            .boxes
            .iter()
            .find(|entry| entry.uid == uid)
            .ok_or_else(|| format!("region {} has no box with uid {uid}", region.id))?,
        None => region
            .boxes
            .first()
            .ok_or_else(|| format!("region {} has no boxes", region.id))?,
    };
    Ok(box_row.clone())
}

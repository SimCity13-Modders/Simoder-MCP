//! session operations for `StandardHostBackend` (split from the host dispatch monolith).

use super::*;

impl StandardHostBackend {
    pub(super) fn op_native_session(
        &self,
        request: NativeSessionRequest,
    ) -> Result<JsonValue, McpToolError> {
        let observation = json!({
            "phase": "city",
            "loadingFinalized": true,
            "cityId": "2",
            "cityUid": "3",
            "regionId": "1"
        });
        let payload = match request.operation {
            NativeSessionOperation::Observe
            | NativeSessionOperation::EnterMenu
            | NativeSessionOperation::LoadCity => observation,
            NativeSessionOperation::SaveCity | NativeSessionOperation::ReturnToMenu => json!({
                "saved": true
            }),
            NativeSessionOperation::SkipIntro => json!({
                "requested": true,
                "wasPlaying": false,
                "introPlaying": false
            }),
            NativeSessionOperation::RegionTemplates => json!({
                "regionTemplates": [{ "key": "1", "status": "ACTIVE" }]
            }),
            NativeSessionOperation::Regions => json!([]),
            NativeSessionOperation::RegionDetails | NativeSessionOperation::CreateSandboxRegion => {
                json!({
                    "id": "1",
                    "sandbox": true,
                    "boxes": [{ "id": "2", "uid": "3", "isClaimed": true }]
                })
            }
            NativeSessionOperation::ClaimCity => json!({
                "region": {
                    "id": "1",
                    "sandbox": true,
                    "boxes": [{ "id": "2", "uid": "3", "isClaimed": true }]
                },
                "city": { "id": "2", "uid": "3", "isClaimed": true }
            }),
            NativeSessionOperation::InspectWorldUnits => json!({
                "regionId": "1",
                "cityId": "2",
                "cityUid": "3",
                "total": 1,
                "offset": 0,
                "unitRefs": ["0,4294967295"],
                "nativeBindings": { "available": false }
            }),
            NativeSessionOperation::InspectWorldUnit => json!({
                "unitRef": "0,4294967295",
                "nativeUnitRef": "0,4294967295",
                "position": [0, 0, 0],
                "unitName": "synthetic-unit",
                "propKey": "synthetic-key"
            }),
        };
        let envelope = if matches!(
            request.operation,
            NativeSessionOperation::EnterMenu | NativeSessionOperation::LoadCity
        ) {
            json!({
                "completed": true,
                "processId": 0,
                "observedAtUtc": Self::FIXTURE_TIME_UTC,
                "result": payload
            })
        } else {
            json!({
                "processId": 0,
                "observedAtUtc": Self::FIXTURE_TIME_UTC,
                "result": payload
            })
        };
        let args = serde_json::to_value(&request).unwrap_or_else(|_| json!({}));
        self.record_and_check("NativeSession", args, json!({ "result": envelope }))
    }

    pub(super) fn op_export_game_code(&self) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "ExportGameCode",
            json!({}),
            json!({
                "result": {
                    "schemaVersion": 1,
                    "processId": 0,
                    "capturedAtUtc": Self::FIXTURE_TIME_UTC,
                    "sourcePath": "synthetic.exe",
                    "sourceSha256": "synthetic-digest",
                    "moduleBase": "0x400000",
                    "artifactPath": "synthetic.bin",
                    "artifactSha256": "synthetic-digest",
                    "provenancePath": "synthetic.json",
                    "format": "pe",
                    "architecture": "x86",
                    "sections": [{
                        "name": ".text",
                        "rva": "0x1000",
                        "fileOffset": 512,
                        "length": 1,
                        "sha256": "synthetic-digest",
                        "differsFromDisk": false
                    }],
                    "limitations": [
                        "Analysis PE only; not a repaired runnable executable.",
                        "Only executable sections contain observed runtime bytes; other sections retain disk bytes.",
                        "Includes existing hooks; imports, object lifetimes and calling conventions remain unverified.",
                        "No writable runtime data or heap exported; section stability is not a whole-process atomic snapshot."
                    ]
                }
            }),
        )
    }

    pub(super) fn op_get_game_modules(&self) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "GetGameModules",
            json!({}),
            json!({
                "result": {
                    "processId": 0,
                    "observedAtUtc": Self::FIXTURE_TIME_UTC,
                    "modules": [{
                        "name": "synthetic.dll",
                        "path": "synthetic.dll",
                        "baseAddress": "0x400000",
                        "imageSize": 4096
                    }]
                }
            }),
        )
    }

    pub(super) fn op_read_game_memory(
        &self,
        address: &str,
        length: i64,
    ) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "ReadGameMemory",
            json!({ "address": address, "length": length }),
            json!({
                "processId": 0,
                "address": address,
                "length": length,
                "hex": "00".repeat(length as usize),
                "sha256": "0".repeat(64),
                "readAtUtc": Self::FIXTURE_TIME_UTC
            }),
        )
    }

    pub(super) fn op_set_mod_enabled(
        &self,
        mod_id: &str,
        enabled: bool,
    ) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "SetModEnabled",
            json!({ "modId": mod_id, "enabled": enabled }),
            json!({
                "result": {
                    "requestId": "synthetic-request",
                    "pid": 0,
                    "success": true,
                    "modId": mod_id,
                    "enabled": enabled,
                    "generation": 1,
                    "error": ""
                }
            }),
        )
    }

    pub(super) fn op_close_game(&self) -> Result<JsonValue, McpToolError> {
        self.record_and_check(
            "CloseGame",
            json!({}),
            json!({
                "result": {
                    "requested": true,
                    "status": "close_queued",
                    "processId": 0,
                    "note": "The game may require save or exit confirmation. A queued request does not prove exit; no force termination is used."
                }
            }),
        )
    }

    pub(super) fn op_start_session(
        &self,
        mode: LaunchMode,
        region_name: Option<&str>,
        city_name: Option<&str>,
    ) -> Result<JsonValue, McpToolError> {
        let mode_str: &'static str = mode.into();
        self.record_and_check(
            "StartSession",
            json!({
                "mode": mode_str,
                "regionName": region_name,
                "cityName": city_name
            }),
            Self::fixture_session_state(),
        )
    }

    pub(super) fn op_get_startup_state(&self) -> Result<JsonValue, McpToolError> {
        self.record_and_check("GetState", json!({}), Self::fixture_session_state())
    }
}

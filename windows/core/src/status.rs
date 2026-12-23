//! CLI `status` 的报告：分别给出整机采集、服务/ETW、数据库状态。

#![cfg(windows)]

use serde_json::{json, Map, Value};

use crate::nic::read_counters;
use crate::pipe::PipeClient;
use crate::store::Store;
use crate::timeutil::unix_to_iso;
use crate::version::{IDENTIFIER, PLATFORM, REPORT_VERSION, VERSION};
use crate::win::{
    installed_service_exe, query_service_info, read_allowed_users, registry_version,
};

pub fn status_report() -> Value {
    let (machine, machine_names, machine_error) = match read_counters() {
        Ok(counters) => {
            let names: Vec<String> = counters.iter().map(|c| c.alias.clone()).collect();
            (
                json!({
                    "available": true,
                    "sampler": "GetIfTable2",
                    "interfaces": counters.len(),
                }),
                Some(names),
                None,
            )
        }
        Err(err) => (
            json!({
                "available": false,
                "sampler": "GetIfTable2",
                "interfaces": 0,
            }),
            None,
            Some(err),
        ),
    };
    let mut machine_obj = machine.as_object().cloned().unwrap_or_default();
    if let Some(names) = machine_names {
        machine_obj.insert("names".into(), json!(names));
    }
    if let Some(err) = machine_error {
        machine_obj.insert("error".into(), json!(err));
    }

    let service_info = query_service_info();
    let mut pipe_ok = false;
    let mut etw_ok = false;
    let mut events_lost: u64 = 0;
    let mut unparsed: u64 = 0;
    let mut unknown_pid: u64 = 0;
    let mut pipe_error: Option<String> = None;
    let mut service_version: Option<String> = None;
    match PipeClient::connect_default(std::time::Duration::from_millis(300)) {
        Ok(mut client) => match client.hello(std::time::Duration::from_millis(800)) {
            Ok(hello) => {
                pipe_ok = true;
                etw_ok = hello.etw_ok;
                events_lost = hello.events_lost;
                unparsed = hello.unparsed;
                unknown_pid = hello.unknown_pid;
                service_version = Some(hello.service_version);
            }
            Err(err) => pipe_error = Some(err),
        },
        Err(err) => pipe_error = Some(err),
    }
    let service = json!({
        "installed": service_info.installed,
        "state": service_info.state,
        "running": service_info.running,
        "pid": service_info.pid,
        "programExists": installed_service_exe().is_file(),
        "programPath": installed_service_exe().to_string_lossy(),
        "allowedUsers": read_allowed_users(),
        "installedVersion": registry_version(),
        "serviceVersion": service_version,
        "pipeOk": pipe_ok,
        "etwOk": etw_ok,
        "eventsLost": events_lost,
        "unparsed": unparsed,
        "unknownPid": unknown_pid,
        "pipeError": pipe_error,
    });

    let db_path = Store::default_path();
    let db_path_text = db_path.to_string_lossy().to_string();
    let db_exists = db_path.is_file();
    let mut recorded_hours: Option<usize> = None;
    let mut first_hour: Option<String> = None;
    let mut db_ok = false;
    let mut db_error: Option<String> = None;
    match Store::open(&db_path) {
        Ok(store) => {
            db_ok = true;
            match store.coverage() {
                Ok((hours, first)) => {
                    recorded_hours = Some(hours);
                    first_hour = first.map(unix_to_iso);
                }
                Err(err) => db_error = Some(err.to_string()),
            }
        }
        Err(err) => db_error = Some(err.to_string()),
    }

    let mut report = Map::new();
    report.insert("version".into(), json!(REPORT_VERSION));
    report.insert("name".into(), json!(IDENTIFIER));
    report.insert("appVersion".into(), json!(VERSION));
    report.insert("platform".into(), json!(PLATFORM));
    report.insert("machine".into(), Value::Object(machine_obj));
    report.insert("service".into(), service);
    report.insert("database".into(), json!(db_path_text));
    report.insert("databaseExists".into(), json!(db_exists));
    report.insert("databaseOk".into(), json!(db_ok));
    report.insert("databaseError".into(), json!(db_error));
    report.insert("recordedHours".into(), json!(recorded_hours));
    report.insert("firstHour".into(), json!(first_hour));
    Value::Object(report)
}

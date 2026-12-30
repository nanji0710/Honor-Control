//! Service-control-manager status query shared by the DTS and ForteMedia
//! backends (replaces .NET `ServiceController.Status`).

use windows::core::{PCWSTR, HRESULT};
use windows::Win32::Foundation::ERROR_SERVICE_DOES_NOT_EXIST;
use windows::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_MANAGER_CONNECT,
    SERVICE_QUERY_STATUS, SERVICE_STATUS,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QueriedServiceStatus {
    Running,
    NotRunning(String),
    Absent,
    QueryError(String),
}

fn win32_code_from_hr(hr: HRESULT) -> u32 {
    let raw = hr.0 as u32;
    if raw & 0xFFFF_0000 == 0x8007_0000 {
        raw & 0xFFFF
    } else {
        raw
    }
}

fn state_name(state: u32) -> String {
    match state {
        1 => "Stopped".to_string(),
        2 => "StartPending".to_string(),
        3 => "StopPending".to_string(),
        4 => "Running".to_string(),
        5 => "ContinuePending".to_string(),
        6 => "PausePending".to_string(),
        7 => "Paused".to_string(),
        other => format!("Unknown({other})"),
    }
}

pub(crate) fn query_service(service_name: &str) -> QueriedServiceStatus {
    let scm = match unsafe { OpenSCManagerW(None, None, SC_MANAGER_CONNECT) } {
        Ok(handle) => handle,
        Err(error) => return QueriedServiceStatus::QueryError(error.message()),
    };

    let name: Vec<u16> = service_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let service = unsafe { OpenServiceW(scm, PCWSTR(name.as_ptr()), SERVICE_QUERY_STATUS) };
    let service = match service {
        Ok(handle) => handle,
        Err(error) => {
            unsafe {
                let _ = CloseServiceHandle(scm);
            }
            if win32_code_from_hr(error.code()) == ERROR_SERVICE_DOES_NOT_EXIST.0 {
                return QueriedServiceStatus::Absent;
            }
            return QueriedServiceStatus::QueryError(error.message());
        }
    };

    let mut status = SERVICE_STATUS::default();
    let query = unsafe { QueryServiceStatus(service, &mut status) };
    unsafe {
        let _ = CloseServiceHandle(service);
        let _ = CloseServiceHandle(scm);
    }

    match query {
        Err(error) => QueriedServiceStatus::QueryError(error.message()),
        Ok(()) => {
            if status.dwCurrentState.0 == 4 {
                QueriedServiceStatus::Running
            } else {
                QueriedServiceStatus::NotRunning(state_name(status.dwCurrentState.0))
            }
        }
    }
}

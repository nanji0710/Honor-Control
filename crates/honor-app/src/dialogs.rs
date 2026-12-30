//! Native file/folder pickers for one-shot UI commands.

use std::mem::size_of;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OPENFILENAMEW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
};
use windows::Win32::UI::Shell::{
    SHBrowseForFolderW, SHGetPathFromIDListW, BROWSEINFOW, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS,
    
};

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_filter(pairs: &[(&str, &str)]) -> Vec<u16> {
    let mut buffer: Vec<u16> = Vec::new();
    for (label, pattern) in pairs {
        buffer.extend(label.encode_utf16());
        buffer.push(0);
        buffer.extend(pattern.encode_utf16());
        buffer.push(0);
    }
    buffer.push(0);
    buffer
}

/// Opens a native dialog for picking one existing file.
pub fn pick_file(title: &str, filter_label: &str, pattern: &str) -> Option<String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let mut file_buffer = vec![0u16; 1024];
    let filter = wide_filter(&[(filter_label, pattern), ("All files", "*.*")]);
    let title_w = wide(title);
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file_buffer.as_mut_ptr()),
        nMaxFile: file_buffer.len() as u32,
        lpstrTitle: PCWSTR(title_w.as_ptr()),
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    let accepted = unsafe { GetOpenFileNameW(&mut dialog) }.as_bool();
    if !accepted {
        return None;
    }
    let end = file_buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(file_buffer.len());
    Some(String::from_utf16_lossy(&file_buffer[..end]))
}

/// Opens a native folder picker.
#[allow(dead_code)]
pub fn pick_folder(title: &str) -> Option<String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let title_w = wide(title);
    let mut display = [0u16; 260];
    let browse = BROWSEINFOW {
        lpszTitle: PCWSTR(title_w.as_ptr()),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
        pszDisplayName: PWSTR(display.as_mut_ptr()),
        ..Default::default()
    };
    let pidl = unsafe { SHBrowseForFolderW(&browse) };
    if pidl.is_null() {
        return None;
    }
    let mut path = [0u16; 260];
    let ok = unsafe { SHGetPathFromIDListW(pidl, &mut path) }.as_bool();
    unsafe {
        CoTaskMemFree(Some(pidl as *const core::ffi::c_void));
    }
    if !ok {
        return None;
    }
    let end = path.iter().position(|unit| *unit == 0).unwrap_or(path.len());
    Some(String::from_utf16_lossy(&path[..end]))
}

/// Opens a native Save dialog for choosing the destination archive.
pub fn pick_save_file(title: &str, default_name: &str, filter_label: &str, pattern: &str) -> Option<String> {
    use windows::Win32::UI::Controls::Dialogs::{
        GetSaveFileNameW, OFN_EXPLORER, OFN_OVERWRITEPROMPT,
    };
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let mut file_buffer = vec![0u16; 1024];
    for (index, unit) in default_name.encode_utf16().enumerate() {
        if index + 1 < file_buffer.len() {
            file_buffer[index] = unit;
        }
    }
    let filter = wide_filter(&[(filter_label, pattern), ("All files", "*.*")]);
    let title_w = wide(title);
    let extension = wide("zip");
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file_buffer.as_mut_ptr()),
        nMaxFile: file_buffer.len() as u32,
        lpstrTitle: PCWSTR(title_w.as_ptr()),
        lpstrDefExt: PCWSTR(extension.as_ptr()),
        Flags: OFN_EXPLORER | OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    let accepted = unsafe { GetSaveFileNameW(&mut dialog) }.as_bool();
    if !accepted {
        return None;
    }
    let end = file_buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(file_buffer.len());
    Some(String::from_utf16_lossy(&file_buffer[..end]))
}

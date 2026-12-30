//! Small RAII wrapper around COM initialization.
//!
//! Every platform entry point that touches COM creates its own apartment on the
//! thread that uses the COM objects, so interfaces never cross threads.

use windows::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED,
};

const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;

pub(crate) struct ComInit {
    should_uninitialize: bool,
}

impl ComInit {
    pub(crate) fn init_mta() -> Result<Self, i32> {
        Self::init(COINIT_MULTITHREADED)
    }

    pub(crate) fn init_sta() -> Result<Self, i32> {
        Self::init(COINIT_APARTMENTTHREADED)
    }

    fn init(mode: COINIT) -> Result<Self, i32> {
        let hr = unsafe { CoInitializeEx(None, mode) };
        if hr.0 >= 0 {
            Ok(Self {
                should_uninitialize: true,
            })
        } else if hr.0 == RPC_E_CHANGED_MODE {
            // The thread already belongs to another apartment: COM is usable, but
            // this call did not add a reference and must not uninitialize it.
            Ok(Self {
                should_uninitialize: false,
            })
        } else {
            Err(hr.0)
        }
    }
}

impl Drop for ComInit {
    fn drop(&mut self) {
        if self.should_uninitialize {
            unsafe { CoUninitialize() };
        }
    }
}

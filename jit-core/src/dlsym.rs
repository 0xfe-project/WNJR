//! Dynamic symbol resolution in the host process (T0 §3.4).
//!
//! Accepts logical unprefixed C symbol names (e.g., "printf", "malloc", "stdout").
//! Both POSIX and Apple `dlsym(RTLD_DEFAULT, name)` take unprefixed C names.

#[cfg(unix)]
mod imp {
    use core::ffi::c_void;

    #[cfg(target_os = "macos")]
    const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;
    #[cfg(not(target_os = "macos"))]
    const RTLD_DEFAULT: *mut c_void = core::ptr::null_mut();

    unsafe extern "C" {
        fn dlsym(handle: *mut c_void, symbol: *const i8) -> *mut c_void;
    }

    pub fn resolve_symbol(name: &str) -> Option<usize> {
        if name.is_empty() || name.as_bytes().contains(&0) {
            return None;
        }
        let mut buf = alloc::vec::Vec::with_capacity(name.len() + 1);
        buf.extend_from_slice(name.as_bytes());
        buf.push(0);
        let ptr = unsafe { dlsym(RTLD_DEFAULT, buf.as_ptr().cast::<i8>()) };
        if ptr.is_null() {
            None
        } else {
            Some(ptr as usize)
        }
    }
}

#[cfg(not(unix))]
mod imp {
    pub fn resolve_symbol(_name: &str) -> Option<usize> {
        None
    }
}

/// Resolve a logical unprefixed C symbol name in the current process.
pub fn resolve_host_symbol(name: &str) -> Option<usize> {
    imp::resolve_symbol(name)
}

#[cfg(all(test, unix))]
mod tests {
    use super::resolve_host_symbol;

    #[test]
    fn resolves_standard_libc_symbols() {
        assert!(resolve_host_symbol("memcpy").is_some());
        assert!(resolve_host_symbol("strlen").is_some());
        assert!(resolve_host_symbol("__nonexistent_wnjr_jit_symbol_12345").is_none());
        assert!(resolve_host_symbol("").is_none());
    }
}

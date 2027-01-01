//! CPU, GPU and RAM load for the start banner. Gathered on a background thread.

use std::process::{Command, Stdio};

use crate::sys::{self, Env};

#[derive(Default, Clone, Copy, Debug)]
pub struct Stats {
    pub cpu: Option<f32>,
    pub gpu: Option<f32>,
    pub ram: Option<f32>,
}

fn nvidia(env: &Env) -> Option<f32> {
    let exe = sys::which("nvidia-smi", env)?;
    let mut cmd = Command::new(exe);
    cmd.args(["--query-gpu=utilization.gpu", "--format=csv,noheader,nounits"])
        .stdin(Stdio::null());
    let out = sys::hide_window(&mut cmd).output().ok()?;
    String::from_utf8_lossy(&out.stdout).lines().next()?.trim().parse().ok()
}

#[cfg(target_os = "linux")]
fn other_gpu() -> Option<f32> {
    std::fs::read_dir("/sys/class/drm").ok()?.flatten().find_map(|e| {
        std::fs::read_to_string(e.path().join("device/gpu_busy_percent"))
            .ok()?
            .trim()
            .parse()
            .ok()
    })
}

/// AMD / Intel on Windows: the performance counters Task Manager uses.
#[cfg(windows)]
fn other_gpu() -> Option<f32> {
    use windows_sys::Win32::System::Performance::*;
    let path: Vec<u16> = "\\GPU Engine(*engtype_3D)\\Utilization Percentage\0"
        .encode_utf16()
        .collect();
    // SAFETY: handles come from the calls before; the item buffer has the size PDH asked for
    unsafe {
        let mut query = std::mem::zeroed();
        if PdhOpenQueryW(std::ptr::null(), 0, &mut query) != 0 {
            return None;
        }
        let result = (|| {
            let mut counter = std::mem::zeroed();
            if PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) != 0 {
                return None;
            }
            PdhCollectQueryData(query);
            std::thread::sleep(std::time::Duration::from_millis(150));
            if PdhCollectQueryData(query) != 0 {
                return None;
            }
            let (mut size, mut count) = (0u32, 0u32);
            PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, std::ptr::null_mut());
            if size == 0 {
                return None;
            }
            // u64 elements keep the items aligned
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            let items = buf.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, items) != 0 {
                return None;
            }
            let sum: f64 = (0..count as usize)
                .map(|i| (*items.add(i)).FmtValue.Anonymous.doubleValue)
                .sum();
            Some(sum.min(100.0) as f32)
        })();
        PdhCloseQuery(query);
        result
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn other_gpu() -> Option<f32> {
    None
}

pub fn gather(env: &Env) -> Stats {
    std::thread::scope(|s| {
        let gpu = s.spawn(|| nvidia(env).or_else(other_gpu));
        let (cpu, ram) = cpu_and_ram();
        Stats {
            cpu,
            ram,
            gpu: gpu.join().unwrap_or(None),
        }
    })
}

#[cfg(not(windows))]
fn cpu_and_ram() -> (Option<f32>, Option<f32>) {
    let Ok(mut sys) = sysinfo::System::new() else {
        return (None, None);
    };
    sys.refresh_cpu_usage();
    std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
    sys.refresh_cpu_usage();
    sys.refresh_memory();
    let cpu = (!sys.cpus().is_empty()).then(|| sys.global_cpu_usage());
    let ram = (sys.total_memory() > 0).then(|| (sys.used_memory() as f64 / sys.total_memory() as f64 * 100.0) as f32);
    (cpu, ram)
}

#[cfg(windows)]
fn cpu_and_ram() -> (Option<f32>, Option<f32>) {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::GetSystemTimes;

    /// (idle, total) processor time; kernel time includes the idle time.
    fn times() -> Option<(u64, u64)> {
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut idle, mut kernel, mut user) = (zero, zero, zero);
        // SAFETY: three valid out-pointers.
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return None;
        }
        let n = |f: FILETIME| u64::from(f.dwHighDateTime) << 32 | u64::from(f.dwLowDateTime);
        Some((n(idle), n(kernel) + n(user)))
    }

    let cpu = times().and_then(|(idle0, total0)| {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let (idle1, total1) = times()?;
        let total = total1.checked_sub(total0).filter(|&t| t > 0)?;
        Some((100.0 * (1.0 - idle1.saturating_sub(idle0) as f64 / total as f64)).clamp(0.0, 100.0) as f32)
    });
    // SAFETY: the structure is plain data and carries its own size.
    let ram = unsafe {
        let mut m: MEMORYSTATUSEX = std::mem::zeroed();
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        (GlobalMemoryStatusEx(&mut m) != 0).then_some(m.dwMemoryLoad as f32)
    };
    (cpu, ram)
}

#[cfg(not(windows))]
pub fn kernel_version() -> String {
    sysinfo::System::kernel_version().ok().unwrap_or_default()
}

/// The Windows build number, e.g. "22631".
#[cfg(windows)]
pub fn kernel_version() -> String {
    use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;
    #[link(name = "ntdll")]
    extern "system" {
        fn RtlGetVersion(info: *mut OSVERSIONINFOW) -> i32;
    }
    // SAFETY: plain data with its size set; RtlGetVersion only fills it in.
    unsafe {
        let mut info: OSVERSIONINFOW = std::mem::zeroed();
        info.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;
        if RtlGetVersion(&mut info) != 0 {
            return String::new();
        }
        info.dwBuildNumber.to_string()
    }
}

/// "Windows 11", "Linux 6.8.0", ...
pub fn system_name() -> String {
    if cfg!(windows) {
        match kernel_version().parse::<u32>() {
            Ok(build) if build >= 22000 => "Windows 11".into(),
            Ok(_) => "Windows 10".into(),
            Err(_) => "Windows".into(),
        }
    } else {
        format!("{} {}", crate::tools::os_name(), kernel_version())
            .trim()
            .to_string()
    }
}

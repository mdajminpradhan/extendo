//! Things that need administrator rights: the display driver, its certificate and a firewall rule.
//! Run by the installer (`extendo.exe --setup`) and by the "Install driver" button in the app.
use super::{from_wide, vdd, wide};
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use windows::core::{w, GUID, HSTRING, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Foundation::*;
use windows::Win32::Security::Cryptography::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

const HARDWARE_ID: &str = "Root\\SudoMaker\\SudoVDA";
const DISPLAY_CLASS: GUID = GUID::from_u128(0x4d36e968_e325_11ce_bfc1_08002be10318);
const REG_KEY: PCWSTR = w!("SOFTWARE\\Extendo");
const RULE: &str = "Extendo";

const OK: i32 = 0;
const FAILED: i32 = 1;
const REBOOT: i32 = 3;
const NO_DRIVER_FOR_CPU: i32 = 4;
const CANCELLED: i32 = 5;

fn data_dir() -> PathBuf {
    std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| "C:\\ProgramData".into()).join("Extendo")
}

fn log(msg: &str) {
    println!("{msg}");
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("setup.log")) {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let _ = writeln!(f, "{t} {msg}");
    }
}

fn driver_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("driver"))).unwrap_or_default()
}

/// (this program, this machine), e.g. a 32-bit Extendo on 64-bit Windows.
fn machines() -> (IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE) {
    let own = match std::env::consts::ARCH {
        "x86" => IMAGE_FILE_MACHINE_I386,
        "aarch64" => IMAGE_FILE_MACHINE_ARM64,
        _ => IMAGE_FILE_MACHINE_AMD64,
    };
    let (mut p, mut n) = (IMAGE_FILE_MACHINE::default(), IMAGE_FILE_MACHINE::default());
    match unsafe { IsWow64Process2(GetCurrentProcess(), &mut p, Some(&mut n)) } {
        Ok(()) => (own, n),
        Err(_) => (own, own),
    }
}

/// Why virtual displays can't work with this download on this PC, if so.
pub fn unsupported() -> Option<String> {
    let (own, native) = machines();
    if own != native {
        let want = if native == IMAGE_FILE_MACHINE_ARM64 { "arm64" } else { "x64" };
        return Some(format!("This PC needs the {want} version of Extendo to create virtual displays. This version can only share real screens."));
    }
    if !driver_dir().join("SudoVDA.inf").exists() {
        return Some(if std::env::consts::ARCH == "x86" {
            "Virtual displays need 64-bit Windows. On 32-bit Windows, Extendo can share the screens you already have.".into()
        } else {
            "The display driver is missing from this copy of Extendo. Please reinstall it.".into()
        });
    }
    None
}

/// Handle `--setup` / `--unsetup`. None: start normally.
pub fn cli() -> Option<i32> {
    match std::env::args().nth(1)?.as_str() {
        "--setup" => Some(install()),
        "--unsetup" => Some(uninstall()),
        _ => None,
    }
}

fn install() -> i32 {
    log(&format!("setup {} ({})", env!("CARGO_PKG_VERSION"), std::env::consts::ARCH));
    allow_firewall();
    if let Some(why) = unsupported() {
        log(&why);
        return NO_DRIVER_FOR_CPU;
    }
    // Another program (e.g. Apollo) may have installed the same driver: use it, don't touch it.
    if !we_installed() && vdd::vd_available() {
        log("a compatible display driver is already installed");
        return OK;
    }
    match install_driver() {
        Ok(reboot) => {
            log(if reboot { "driver installed, restart needed" } else { "driver installed" });
            if reboot && !wait_ready() {
                REBOOT
            } else if wait_ready() {
                OK
            } else {
                log("the driver was installed but does not start");
                FAILED
            }
        }
        Err(e) => {
            log(&format!("driver installation failed: {e}"));
            FAILED
        }
    }
}

fn wait_ready() -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(15) {
        if vdd::vd_available() {
            vdd::disconnect();
            return true;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    false
}

fn we_installed() -> bool {
    unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, REG_KEY, w!("DriverInstalled"), RRF_RT_REG_SZ, None, None, None).is_ok() }
}

fn install_driver() -> Result<bool, String> {
    let dir = driver_dir();
    let cert = std::fs::read(dir.join("extendo-driver.cer")).map_err(|e| format!("certificate: {e}"))?;
    remove_certificate();
    for store in [w!("ROOT"), w!("TrustedPublisher")] {
        add_certificate(store, &cert)?;
    }
    if devices(|_, _| {})? == 0 {
        create_device()?;
    }
    // Remember it before going on, so that a failed installation can be cleaned up too.
    let one = wide("1");
    let _ = unsafe { RegSetKeyValueW(HKEY_LOCAL_MACHINE, REG_KEY, w!("DriverInstalled"), REG_SZ.0, Some(one.as_ptr().cast()), 4) };
    let inf = HSTRING::from(dir.join("SudoVDA.inf").as_os_str());
    let mut reboot = windows::core::BOOL(0);
    unsafe { UpdateDriverForPlugAndPlayDevicesW(None, &HSTRING::from(HARDWARE_ID), &inf, INSTALLFLAG_FORCE, Some(&mut reboot)) }
        .map_err(|e| format!("{} ({:#010x})", e.message(), e.code().0))?;
    Ok(reboot.as_bool())
}

fn create_device() -> Result<(), String> {
    let e = |e: windows::core::Error| format!("could not add the display adapter: {}", e.message());
    unsafe {
        let set = SetupDiCreateDeviceInfoList(Some(&DISPLAY_CLASS), None).map_err(e)?;
        let r = (|| {
            let mut d = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            SetupDiCreateDeviceInfoW(set, w!("Display"), &DISPLAY_CLASS, None, None, DICD_GENERATE_ID, Some(&mut d))?;
            let ids: Vec<u8> = HARDWARE_ID.encode_utf16().chain([0, 0]).flat_map(u16::to_le_bytes).collect();
            SetupDiSetDeviceRegistryPropertyW(set, &mut d, SPDRP_HARDWAREID, Some(&ids))?;
            SetupDiCallClassInstaller(DIF_REGISTERDEVICE, set, Some(&d))
        })();
        let _ = SetupDiDestroyDeviceInfoList(set);
        r.map_err(e)
    }
}

/// Call `f` for each installed adapter of our kind and count them.
fn devices(mut f: impl FnMut(HDEVINFO, &SP_DEVINFO_DATA)) -> Result<u32, String> {
    unsafe {
        let set = SetupDiGetClassDevsW(Some(&DISPLAY_CLASS), None, None, SETUP_DI_GET_CLASS_DEVS_FLAGS(0)).map_err(|e| e.message().to_string())?;
        let mut n = 0;
        let mut i = 0;
        loop {
            let mut d = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            if SetupDiEnumDeviceInfo(set, i, &mut d).is_err() {
                break;
            }
            i += 1;
            let mut buf = [0u8; 1024];
            if SetupDiGetDeviceRegistryPropertyW(set, &d, SPDRP_HARDWAREID, None, Some(&mut buf), None).is_err() {
                continue;
            }
            let text: Vec<u16> = buf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            if from_wide(&text).eq_ignore_ascii_case(HARDWARE_ID) {
                n += 1;
                f(set, &d);
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
        Ok(n)
    }
}

fn open_store(name: PCWSTR) -> windows::core::Result<HCERTSTORE> {
    unsafe {
        CertOpenStore(
            CERT_STORE_PROV_SYSTEM_W,
            CERT_QUERY_ENCODING_TYPE(0),
            None,
            CERT_OPEN_STORE_FLAGS(CERT_SYSTEM_STORE_LOCAL_MACHINE_ID << CERT_SYSTEM_STORE_LOCATION_SHIFT),
            Some(name.as_ptr().cast()),
        )
    }
}

fn add_certificate(store: PCWSTR, der: &[u8]) -> Result<(), String> {
    unsafe {
        let s = open_store(store).map_err(|e| format!("certificate store: {}", e.message()))?;
        let r = CertAddEncodedCertificateToStore(Some(s), X509_ASN_ENCODING, der, CERT_STORE_ADD_REPLACE_EXISTING, None);
        let _ = CertCloseStore(Some(s), 0);
        r.map_err(|e| format!("certificate: {}", e.message()))
    }
}

/// Remove the certificates of this and earlier Extendo versions.
fn remove_certificate() {
    for store in [w!("ROOT"), w!("TrustedPublisher")] {
        unsafe {
            let Ok(s) = open_store(store) else { continue };
            loop {
                let c = CertFindCertificateInStore(s, X509_ASN_ENCODING, 0, CERT_FIND_SUBJECT_STR_W, Some(w!("Extendo Display Driver").as_ptr().cast()), None);
                // Deleting also releases the certificate.
                if c.is_null() || CertDeleteCertificateFromStore(c).is_err() {
                    break;
                }
            }
            let _ = CertCloseStore(Some(s), 0);
        }
    }
}

fn uninstall() -> i32 {
    log("unsetup");
    netsh(&["delete", "rule", &format!("name={RULE}")]);
    if !we_installed() {
        return OK;
    }
    let mut reboot = false;
    let r = devices(|set, d| unsafe {
        let mut b = windows::core::BOOL(0);
        match SetupDiCallClassInstaller(DIF_REMOVE, set, Some(d)) {
            Ok(()) => {
                let mut p = SP_DEVINSTALL_PARAMS_W { cbSize: size_of::<SP_DEVINSTALL_PARAMS_W>() as u32, ..Default::default() };
                if SetupDiGetDeviceInstallParamsW(set, Some(d), &mut p).is_ok() {
                    b = (p.Flags.0 & (DI_NEEDREBOOT.0 | DI_NEEDRESTART.0) != 0).into();
                }
            }
            Err(e) => log(&format!("could not remove the display adapter: {}", e.message())),
        }
        reboot |= b.as_bool();
    });
    if let Err(e) = r {
        log(&e);
    }
    remove_packages();
    remove_certificate();
    let _ = unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, REG_KEY) };
    log("driver removed");
    if reboot {
        REBOOT
    } else {
        OK
    }
}

/// Delete our copies from the Windows driver store (oemNN.inf).
fn remove_packages() {
    let inf_dir = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("INF");
    for e in std::fs::read_dir(inf_dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().to_lowercase();
        if !(name.starts_with("oem") && name.ends_with(".inf")) {
            continue;
        }
        let Ok(raw) = std::fs::read(e.path()) else { continue };
        // INF files are ANSI or UTF-16; dropping the zero bytes makes both searchable.
        let text = String::from_utf8_lossy(&raw.into_iter().filter(|b| *b != 0).collect::<Vec<_>>()).to_lowercase();
        if text.contains(&HARDWARE_ID.to_lowercase()) {
            let r = unsafe { SetupUninstallOEMInfW(&HSTRING::from(name.as_str()), SUOI_FORCEDELETE, None) }.ok();
            if let Err(e) = r {
                log(&format!("could not delete {name}: {}", e.message()));
            }
        }
    }
}

fn netsh(args: &[&str]) -> bool {
    let r = std::process::Command::new("netsh")
        .args(["advfirewall", "firewall"])
        .args(args)
        .creation_flags(CREATE_NO_WINDOW.0)
        .output();
    matches!(r, Ok(o) if o.status.success())
}

/// Let devices on the same network connect. Windows calls many home networks "public", so the
/// rule covers every profile but only the local subnet.
fn allow_firewall() {
    let Ok(exe) = std::env::current_exe() else { return };
    // Also clears "blocked" entries left by a cancelled Windows firewall prompt.
    netsh(&["delete", "rule", "name=all", &format!("program={}", exe.display())]);
    let ok = netsh(&["add", "rule", &format!("name={RULE}"), "dir=in", "action=allow", &format!("program={}", exe.display()), "enable=yes", "profile=any", "remoteip=localsubnet"]);
    log(if ok { "firewall rule added" } else { "could not add the firewall rule" });
}

/// Run the setup with administrator rights (Windows asks the user) and wait for it.
pub fn run_elevated() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    vdd::disconnect();
    let file = HSTRING::from(exe.as_os_str());
    let mut i = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: w!("--setup"),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    let code = unsafe {
        match ShellExecuteExW(&mut i) {
            Ok(()) => {
                let mut code = FAILED as u32;
                if WaitForSingleObject(i.hProcess, 180_000) == WAIT_OBJECT_0 {
                    let _ = GetExitCodeProcess(i.hProcess, &mut code);
                }
                let _ = CloseHandle(i.hProcess);
                code as i32
            }
            Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => CANCELLED,
            Err(e) => return Err(e.message().to_string()),
        }
    };
    match code {
        OK => Ok(()),
        REBOOT => Err("The driver is installed. Restart Windows to finish.".into()),
        CANCELLED => Err("Windows needs your permission to install the display driver. Try again and choose Yes.".into()),
        NO_DRIVER_FOR_CPU => Err(unsupported().unwrap_or_else(|| "The display driver doesn't support this PC".into())),
        _ => Err(format!("The display driver could not be installed. Details: {}", data_dir().join("setup.log").display())),
    }
}

//! Windows: (re)installing the helper service from the settings page. The
//! setup program normally does this; here it is a repair path. Elevation goes
//! through the standard UAC prompt.

use crate::i18n::tr;
use std::path::Path;

use anyhow::{Context, Result, bail};
use duoray_core::helper_proto::SERVICE_NAME;

use crate::connection::hidden;

/// Runs a PowerShell script elevated and waits for it.
fn run_elevated(script: &str) -> Result<()> {
    let path = std::env::temp_dir().join(format!("duoray-helper-{}.ps1", std::process::id()));
    // UTF-8 with BOM so Windows PowerShell 5 reads non-ASCII paths correctly.
    std::fs::write(&path, [b"\xEF\xBB\xBF".as_slice(), script.as_bytes()].concat())?;
    let launcher = format!(
        "try {{ $p = Start-Process powershell -Verb RunAs -Wait -PassThru -WindowStyle Hidden \
         -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File','{}'; exit $p.ExitCode }} \
         catch {{ exit 1223 }}",
        path.display().to_string().replace('\'', "''")
    );
    let status = hidden(std::process::Command::new("powershell").args(["-NoProfile", "-Command", &launcher]))
        .status()
        .context(tr("не удалось запустить PowerShell"))?;
    let _ = std::fs::remove_file(&path);
    match status.code() {
        Some(0) => Ok(()),
        Some(1223) => bail!(tr("установка отменена")),
        code => bail!(trf!("установка не удалась (код {code})", code = format!("{code:?}"))),
    }
}

fn quote(p: &Path) -> String {
    format!("'{}'", p.display().to_string().replace('\'', "''"))
}

pub fn install() -> Result<()> {
    let src = std::env::current_exe()?.parent().context("no exe dir")?.to_path_buf();
    // Check the whole bundle before asking for elevation or stopping a working service.
    let files = [
        "duoray-helper.exe",
        "wintun.dll",
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        "duotun_netstack.dll",
    ];
    for file in files {
        if !src.join(file).is_file() {
            bail!(trf!("Рядом с DUORAY нет файла {file}. Переустановите программу.", file = file));
        }
    }
    crate::helper::check_fresh(&src.join("duoray-helper.exe"))?;
    let script = format!(
        r#"$ErrorActionPreference = 'Stop'
$src = {src}
$dir = Join-Path $env:ProgramFiles 'DUORAY'
New-Item -ItemType Directory -Force -Path $dir | Out-Null
if (Get-Service -Name {SERVICE_NAME} -ErrorAction SilentlyContinue) {{
    Stop-Service -Name {SERVICE_NAME} -Force -ErrorAction SilentlyContinue
    sc.exe delete {SERVICE_NAME} | Out-Null
    Start-Sleep -Seconds 2
}}
if ((Resolve-Path $src).Path -ne (Resolve-Path $dir).Path) {{
    foreach ($file in @({files})) {{
        Copy-Item (Join-Path $src $file) $dir -Force
    }}
}}
$bin = '"' + (Join-Path $dir 'duoray-helper.exe') + '" --service'
New-Service -Name {SERVICE_NAME} -BinaryPathName $bin -DisplayName 'DUORAY TUN helper' -StartupType Automatic | Out-Null
Start-Service -Name {SERVICE_NAME}
"#,
        src = quote(&src),
        files = files.map(|name| format!("'{name}'")).join(", "),
    );
    run_elevated(&script)
}

pub fn uninstall() -> Result<()> {
    run_elevated(&format!(
        r#"Stop-Service -Name {SERVICE_NAME} -Force -ErrorAction SilentlyContinue
sc.exe delete {SERVICE_NAME} | Out-Null
"#
    ))
}

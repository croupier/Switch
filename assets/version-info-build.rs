// Общий генератор ресурсов Windows для бинарников qexSwitcher.
//
// Подключается через `include!` из `build.rs` каждого exe, чтобы номер версии и иконка не
// разъезжались между `switch.exe`, `stub.exe` и `switch-ui.exe`: источник один — `Cargo.toml`
// и файл `crates/ui/icons/icon.ico`.
//
// Зачем это вообще нужно: без блока версии проводник показывает «switch» без описания и без
// колонки «Версия», а MSI в «Установке и удалении программ» берёт иконку из самого exe.
//
// Ресурсы компилирует `rc.exe` из Windows SDK — его ищет `embed-resource`, в `%PATH%` его нет.

use std::{env, fs, path::PathBuf};

/// `name` — то, что человек видит как имя файла (`switch`, `stub`); `desc` — описание в
/// свойствах файла и в списке процессов.
pub fn embed(name: &str, desc: &str) {
    println!("cargo:rerun-if-changed=build.rs");
    let crate_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("нет CARGO_MANIFEST_DIR"));
    let root = crate_dir.join("..").join("..");
    let template = root.join("assets").join("version-info.rc.in");
    let icon = root.join("crates").join("ui").join("icons").join("icon.ico");
    println!("cargo:rerun-if-changed={}", template.display());
    println!("cargo:rerun-if-changed={}", icon.display());

    // 0.1.0 -> «0, 1, 0, 0» для числовых полей и «0.1.0.0» для строк. Суффикс вроде -rc1
    // отбрасываем: rc.exe принимает только цифры.
    let base = env::var("CARGO_PKG_VERSION").expect("нет CARGO_PKG_VERSION");
    let base = base.split('-').next().unwrap_or("0.0.0");
    let mut parts: Vec<String> = base.split('.').map(|p| p.to_string()).collect();
    while parts.len() < 4 {
        parts.push("0".to_string());
    }
    let verquad = parts[..4].join(", ");
    let verstr = parts[..4].join(".");

    let rc = fs::read_to_string(&template)
        .unwrap_or_else(|err| panic!("не прочесть {}: {err}", template.display()))
        .replace("@VERQUAD@", &verquad)
        .replace("@VERSTR@", &verstr)
        .replace("@NAME@", name)
        .replace("@DESC@", desc)
        // rc.exe понимает и обратные слеши, но в строке ресурса их пришлось бы удваивать;
        // Win32 принимает прямые, поэтому путь отдаём в таком виде.
        .replace("@ICON@", &icon.canonicalize().unwrap_or(icon).display().to_string().replace('\\', "/"))
        .replace("@MANIFEST@", &render_manifest(name, &verstr));

    let out = PathBuf::from(env::var("OUT_DIR").expect("нет OUT_DIR")).join(format!("{name}.rc"));
    fs::write(&out, rc).unwrap_or_else(|err| panic!("не записать {}: {err}", out.display()));
    embed_resource::compile(&out, embed_resource::NONE)
        .manifest_optional()
        .unwrap_or_else(|err| panic!("rc.exe не собрал ресурсы для {name}: {err}"));
}

/// Манифест для ресурса RT_MANIFEST: подставляет имя и версию в `assets/app.manifest`, пишет
/// готовое в `OUT_DIR` и возвращает путь в виде, пригодном для строки rc-файла.
///
/// Подстановка нужна здесь, а не в rc-шаблоне: rc.exe раскрывает свои макросы только в тексте
/// `.rc`, содержимое файла манифеста он передаёт как есть, а `assemblyIdentity version` обязан
/// быть числом вида «0.2.0.0».
fn render_manifest(name: &str, verstr: &str) -> String {
    let crate_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("нет CARGO_MANIFEST_DIR"));
    let src = crate_dir
        .join("..")
        .join("..")
        .join("assets")
        .join("app.manifest");
    println!("cargo:rerun-if-changed={}", src.display());
    let text = fs::read_to_string(&src)
        .unwrap_or_else(|err| panic!("не прочесть {}: {err}", src.display()))
        .replace("@NAME@", name)
        .replace("@VERSTR@", verstr);
    let out = PathBuf::from(env::var("OUT_DIR").expect("нет OUT_DIR")).join(format!("{name}.manifest"));
    fs::write(&out, text).unwrap_or_else(|err| panic!("не записать {}: {err}", out.display()));
    out.display().to_string().replace('\\', "/")
}

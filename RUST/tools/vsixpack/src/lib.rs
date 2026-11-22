//! D-5 패키징 도구 — vsix_plan/05-Rust-구현상세 §3.
//!
//! 하는 일: 스테이징 트리를 받아 `.vsix` (zip) 로 조립한다.
//!   fn main(--stage <dir> --out <file.vsix>)
//!     1. zip 생성 (zip 0.6 — engine 이 이미 쓰는 workspace dep, 실측)
//!     2. 루트에 2개: [Content_Types].xml , extension.vsixmanifest
//!     3. 나머지는 extension/ 아래로
//!     4. 압축: deflate (FileOptions::default() — engine::cowork::write_zip 과 같은 규약)
//!   fn compare(--against <orig.vsix>)
//!     항목 목록 + manifest 비교. ← 바이트 비교 아님 (05 §2 — 압축 구조 미검증 리스크 명시).
//!
//! 원본 실측 (vsix/connect-code-1.8.4.vsix, 4,462,260 B): 1,308개 항목 — 루트 2종 +
//! extension/ 아래 1,306개 (readme.md·package.nls*.json·package.json·LICENSE.txt·scripts/·
//! out/·assets/·resources/·node_modules/). 디렉터리 항목 없음 (파일만). method 8 (deflate).
//!
//! AGENTS.md §12 — `.vsix` **생성 실행(D-6) 은 사용자 명시 전 금지**. 도구 자체는 그 자리다.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// 원본 `[Content_Types].xml` — vsce 기본 템플릿과 같고 원본 VSIX 에서 실측한 전문 그대로.
const CONTENT_TYPES_XML: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n",
    "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">",
    "<Default Extension=\".cjs\" ContentType=\"application/octet-stream\"/>",
    "<Default Extension=\".css\" ContentType=\"text/css\"/>",
    "<Default Extension=\".html\" ContentType=\"text/html\"/>",
    "<Default Extension=\".js\" ContentType=\"application/javascript\"/>",
    "<Default Extension=\".json\" ContentType=\"application/json\"/>",
    "<Default Extension=\".map\" ContentType=\"application/json\"/>",
    "<Default Extension=\".md\" ContentType=\"text/markdown\"/>",
    "<Default Extension=\".mjs\" ContentType=\"application/javascript\"/>",
    "<Default Extension=\".png\" ContentType=\"image/png\"/>",
    "<Default Extension=\".svg\" ContentType=\"image/svg+xml\"/>",
    "<Default Extension=\".ts\" ContentType=\"video/mp2t\"/>",
    "<Default Extension=\".txt\" ContentType=\"text/plain\"/>",
    "<Default Extension=\".vsixmanifest\" ContentType=\"text/xml\"/>",
    "</Types>\n"
);

/// 스테이징 트리의 파일 목록 (zip 항목 이름 → 절대 경로). 디렉터리는 넣지 않는다 (원본 실측).
pub fn staging_files(stage: &Path) -> std::io::Result<Vec<(String, PathBuf)>> {
    let mut out = Vec::new();
    let mut stack = vec![stage.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir)? {
            let p = e?.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let rel = p
                    .strip_prefix(stage)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((format!("extension/{rel}"), p));
            }
        }
    }
    out.sort();
    Ok(out)
}

fn read_json(path: &Path) -> Option<serde_json::Value> {
    // serde_json — 엔진이 이미 쓰는 workspace dep 재사용 (05 §0: 신규 의존성 0).
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// nls 치환 — package.json 의 `%키%` 를 `package.nls.json` 값으로 바꾼다 (vsce 규약).
fn resolve_nls(value: &str, stage: &Path) -> String {
    let trimmed = value.trim();
    if !(trimmed.starts_with('%') && trimmed.ends_with('%') && trimmed.len() > 1) {
        return value.to_string();
    }
    let key = &trimmed[1..trimmed.len() - 1];
    let nls = read_json(&stage.join("package.nls.json"));
    nls
        .as_ref()
        .and_then(|v| v.get(key))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| value.to_string())
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// 스테이징 package.json (+nls) 에서 manifest 를 만든다 — 원본 VSIX 의 것과 같은 필드.
/// 필드 순서는 원본 실측 그대로 (Metadata → Installation → Dependencies → Assets).
pub fn build_manifest(stage: &Path) -> Option<String> {
    let pkg = read_json(&stage.join("package.json"))?;
    // vsce 는 배열 필드(keywords·categories) 를 쉼표로 join 해 manifest 에 넣는다 (원본 실측).
    let get = |k: &str| match pkg.get(k) {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(a)) => a.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join(","),
        _ => String::new(),
    };
    let name = get("name");
    let version = get("version");
    let publisher = get("publisher");
    let display = {
        let d = get("displayName");
        if d.is_empty() { name.clone() } else { d }
    };
    let description = resolve_nls(&get("description"), stage);
    let tags = get("keywords");
    let categories = get("categories");
    let engine = pkg
        .get("engines")
        .and_then(|e| e.get("vscode"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    Some(format!(
        concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n",
            "\t<PackageManifest Version=\"2.0.0\" xmlns=\"http://schemas.microsoft.com/developer/vsx-schema/2011\" xmlns:d=\"http://schemas.microsoft.com/developer/vsx-schema-design/2011\">\n",
            "\t\t<Metadata>\n",
            "\t\t\t<Identity Language=\"en-US\" Id=\"{id}\" Version=\"{version}\" Publisher=\"{publisher}\" />\n",
            "\t\t\t<DisplayName>{display}</DisplayName>\n",
            "\t\t\t<Description xml:space=\"preserve\">{description}</Description>\n",
            "\t\t\t<Tags>{tags}</Tags>\n",
            "\t\t\t<Categories>{categories}</Categories>\n",
            "\t\t\t<GalleryFlags>Public</GalleryFlags>\n",
            "\t\t\t<Properties>\n",
            "\t\t\t\t<Property Id=\"Microsoft.VisualStudio.Code.Engine\" Value=\"{engine}\" />\n",
            "\t\t\t\t<Property Id=\"Microsoft.VisualStudio.Code.ExtensionKind\" Value=\"workspace\" />\n",
            "\t\t\t</Properties>\n",
            "\t\t\t<License>extension/LICENSE.txt</License>\n",
            "\t\t\t<Icon>extension/assets/icon.png</Icon>\n",
            "\t\t</Metadata>\n",
            "\t\t<Installation>\n",
            "\t\t\t<InstallationTarget Id=\"Microsoft.VisualStudio.Code\"/>\n",
            "\t\t</Installation>\n",
            "\t\t<Dependencies/>\n",
            "\t\t<Assets>\n",
            "\t\t\t<Asset Type=\"Microsoft.VisualStudio.Code.Manifest\" Path=\"extension/package.json\" Addressable=\"true\" />\n",
            "\t\t\t<Asset Type=\"Microsoft.VisualStudio.Services.Content.Details\" Path=\"extension/readme.md\" Addressable=\"true\" />\n",
            "\t\t\t<Asset Type=\"Microsoft.VisualStudio.Services.Content.License\" Path=\"extension/LICENSE.txt\" Addressable=\"true\" />\n",
            "\t\t\t<Asset Type=\"Microsoft.VisualStudio.Services.Icons.Default\" Path=\"extension/assets/icon.png\" Addressable=\"true\" />\n",
            "\t\t</Assets>\n",
            "\t</PackageManifest>\n"
        ),
        id = xml_escape(&name),
        version = xml_escape(&version),
        publisher = xml_escape(&publisher),
        display = xml_escape(&display),
        description = xml_escape(&description),
        tags = xml_escape(&tags),
        categories = xml_escape(&categories),
        engine = xml_escape(&engine),
    ))
}

/// `.vsix` 조립 — 루트 2종 + extension/ 아래 스테이징 파일 전부, deflate.
pub fn pack(stage: &Path, out: &Path) -> Result<(), String> {
    let manifest = build_manifest(stage).ok_or("스테이징에 package.json 이 없다")?;
    let files = staging_files(stage).map_err(|e| e.to_string())?;
    if files.is_empty() {
        return Err("스테이징이 비었다".into());
    }
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let file = std::fs::File::create(out).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::FileOptions::default(); // deflate — 원본 VSIX method 8 (실측)

    // 루트 2종 (원본 실측: 이 둘만 루트에 있다).
    zip.start_file("[Content_Types].xml", options)
        .map_err(|e| e.to_string())?;
    zip.write_all(CONTENT_TYPES_XML.as_bytes())
        .map_err(|e| e.to_string())?;
    zip.start_file("extension.vsixmanifest", options)
        .map_err(|e| e.to_string())?;
    zip.write_all(manifest.as_bytes()).map_err(|e| e.to_string())?;

    // extension/ 아래 (파일만 — 디렉터리 항목 없음).
    for (name, path) in &files {
        zip.start_file(name.as_str(), options).map_err(|e| e.to_string())?;
        zip.write_all(&std::fs::read(path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    }
    zip.finish().map(|_| ()).map_err(|e| e.to_string())
}

/// zip 항목 이름 집합 (읽기 전용 — 원본 VSIX 비교용).
pub fn zip_names(vsix: &Path) -> std::io::Result<BTreeSet<String>> {
    let file = std::fs::File::open(vsix)?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| std::io::Error::other(e))?;
    let mut names = BTreeSet::new();
    for i in 0..archive.len() {
        let name = archive.by_index(i).map_err(|e| std::io::Error::other(e))?.name().to_string();
        names.insert(name);
    }
    Ok(names)
}

/// zip 안에서 매니페스트 본문을 꺼낸다.
pub fn zip_text(vsix: &Path, name: &str) -> std::io::Result<String> {
    let file = std::fs::File::open(vsix)?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| std::io::Error::other(e))?;
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).map_err(|e| std::io::Error::other(e))?;
        if f.name() == name {
            let mut buf = Vec::new();
            f.read_to_end(&mut buf).map_err(|e| std::io::Error::other(e))?;
            return Ok(String::from_utf8_lossy(&buf).into_owned());
        }
    }
    Err(std::io::Error::other(format!("항목 없음: {name}")))
}

/// manifest 필드 추출 (XML 텍스트에서 — 바이트 비교 아님).
pub fn manifest_fields(xml: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in xml.lines() {
        let t = line.trim();
        if t.starts_with("<Identity ") {
            for attr in ["Id", "Version", "Publisher"] {
                if let Some(v) = xml_attr(t, attr) {
                    out.push((format!("Identity.{attr}"), v));
                }
            }
        } else if let Some(inner) = tag_text(t, "DisplayName") {
            out.push(("DisplayName".into(), inner));
        } else if let Some(inner) = tag_text(t, "Description") {
            out.push(("Description".into(), inner));
        } else if let Some(inner) = tag_text(t, "Tags") {
            out.push(("Tags".into(), inner));
        } else if let Some(inner) = tag_text(t, "Categories") {
            out.push(("Categories".into(), inner));
        } else if t.starts_with("<Property Id=\"Microsoft.VisualStudio.Code.Engine\"") {
            if let Some(v) = xml_attr(t, "Value") {
                out.push(("Engine".into(), v));
            }
        } else if t.starts_with("<Asset ") {
            let ty = xml_attr(t, "Type").unwrap_or_default();
            let path = xml_attr(t, "Path").unwrap_or_default();
            out.push((format!("Asset.{ty}"), path));
        } else if t.starts_with("<InstallationTarget ") {
            if let Some(v) = xml_attr(t, "Id") {
                out.push(("InstallationTarget".into(), v));
            }
        }
    }
    out
}

fn xml_attr(s: &str, attr: &str) -> Option<String> {
    let pat = format!("{attr}=\"");
    let i = s.find(&pat)? + pat.len();
    let rest = &s[i..];
    let j = rest.find('"')?;
    Some(rest[..j].to_string())
}

fn tag_text(line: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    if !line.starts_with(&open) {
        return None;
    }
    let close = line.rfind(&format!("</{tag}>"))?;
    let gt = line.find('>')? + 1;
    if close < gt {
        return None;
    }
    Some(line[gt..close].to_string())
}

pub fn arg_value(argv: &[String], flag: &str) -> Option<String> {
    let i = argv.iter().position(|a| a == flag)?;
    argv.get(i + 1).cloned()
}

/// CLI 본체 — main.rs 에서 부른다 (lib/bin 분리 규약).
pub fn cli(argv: Vec<String>) -> ExitCode {
    // argv 는 호출자(main.rs — env::args().skip(1)) 가 준다. 파라미터를 그대로 쓴다 (wiring-04-05: 시그니처가 정본).
    let compare_mode = argv.first().map(|a| a == "compare").unwrap_or(false);
    let argv: Vec<String> = if compare_mode {
        argv[1..].to_vec()
    } else {
        argv
    };

    // compare 는 zip 두 개를 비교한다 (만든 것 ↔ 원본).
    let Some(stage) = arg_value(&argv, if compare_mode { "--mine" } else { "--stage" }).map(PathBuf::from) else {
        eprintln!("usage: connect-vsixpack --stage <dir> --out <file.vsix> | connect-vsixpack compare --mine <mine.vsix> --against <orig.vsix>");
        return ExitCode::from(2);
    };

    if compare_mode {
        let Some(against) = arg_value(&argv, "--against").map(PathBuf::from) else {
            eprintln!("compare 에는 --against <orig.vsix> 가 필요합니다.");
            return ExitCode::from(2);
        };
        match compare(&stage, &against) {
            Ok(diff) => {
                println!("{diff}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("compare 실패: {e}");
                ExitCode::from(1)
            }
        }
    } else {
        // D-6 (실행) 는 AGENTS.md §12 — 사용자 명시 전 금지. 여기까지 왔다는 건 지시했다는 뜻.
        let Some(out) = arg_value(&argv, "--out").map(PathBuf::from) else {
            eprintln!("pack 에는 --out <file.vsix> 가 필요합니다.");
            return ExitCode::from(2);
        };
        match pack(&stage, &out) {
            Ok(()) => {
                println!("패키징 완료: {} ({} 항목)", out.display(), zip_names(&out).map(|s| s.len()).unwrap_or(0));
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("pack 실패: {e}");
                ExitCode::from(1)
            }
        }
    }
}

/// 원본 VSIX 경로 — drift 시험과 같은 규약 (읽기 전용 저장소, 없으면 건너뜀).
const ORIGINAL_VSIX: &str = match option_env!("CONNECT_ORIGINAL_REPO") {
    Some(p) => p,
    None => "D:/0.Mac_backup/CONNECT-Code_GUI",
};

/// 항목 목록 + manifest 비교 (바이트 비교 아님 — 05 §2 리스크 명시 그대로).
pub fn compare(mine: &Path, against: &Path) -> Result<String, String> {
    let a = zip_names(mine).map_err(|e| e.to_string())?;
    let b = zip_names(against).map_err(|e| e.to_string())?;
    let only_mine: Vec<_> = a.difference(&b).collect();
    let only_theirs: Vec<_> = b.difference(&a).collect();
    let fa = manifest_fields(&zip_text(mine, "extension.vsixmanifest").map_err(|e| e.to_string())?);
    let fb = manifest_fields(&zip_text(against, "extension.vsixmanifest").map_err(|e| e.to_string())?);
    let mut lines = vec![format!(
        "항목: mine {} vs original {} | 나만 있음 {} | 원본만 {} ",
        a.len(),
        b.len(),
        only_mine.len(),
        only_theirs.len()
    )];
    for key in ["Identity.Id", "Identity.Version", "Identity.Publisher", "DisplayName", "Description", "Tags", "Categories", "Engine", "InstallationTarget"] {
        let va = fa.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        let vb = fb.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        let verdict = if va == vb {
            "=".to_string()
        } else {
            format!("!= 원본: {}", vb.unwrap_or("(없음)"))
        };
        lines.push(format!("  {key}: {} {verdict}", va.unwrap_or("(없음)")));
    }
    Ok(lines.join("\n"))
}

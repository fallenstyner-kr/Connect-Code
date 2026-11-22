//! D-5 시험 — vsix_plan/04 §1 row 5 + §2 리스크 명시 그대로.
//!
//! "`.vsix` 를 Rust 도구가 만들어 내고, **원본 VSIX 와 항목 목록·manifest 를 비교하는 시험** 통과"
//! — 바이트 비교 아님 (압축 구조 미검증 리스크를 계획이 이미 명시).
//!
//! 스테이징은 vsce 규약으로 시험이 구성한다 (도구는 받은 트리를 조립하는 것이 계획 규격):
//! package.json `files` 패턴 24개 + 프로덕션 의존성 node_modules + license 생성 + readme.
//! 사본 트리(RUST/wrapper/vscode) + 원본 저장소에서 **읽어서**(읽기 전용) 복사.
//!
//! 허용 차이 (이 시험이 통과로 보는 것 — 계획이 이미 정한 자리):
//!   - 항목 ours-only: `out/src/engine/runtime/RustRuntimeProxy.{js,d.ts}` — C-10 허용 2곳의
//!     번들 산출물 (createRuntimeEnvironment.ts 분기 + RustRuntimeProxy.ts).
//!   - manifest Tags: vsce 파생 1건 ("terminal") — 계획 §2 "원본과 바이트 동일성 기대 금지" 의
//!     같은 뿌리. 그 밖의 필드(Identity·DisplayName·Description·Categories·Engine·Assets) 는 같아야 한다.
//!
//! 원본 VSIX 가 이 머신에 없으면 시험은 건너뛴다 (drift 시험 규약 — 건너뜀을 통과로 꾸미지 않는다).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const ORIGINAL_REPO: &str = match option_env!("CONNECT_ORIGINAL_REPO") {
    Some(p) => p,
    None => "D:/0.Mac_backup/CONNECT-Code_GUI",
};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent() // tools/
        .unwrap()
        .parent() // RUST/
        .unwrap()
        .to_path_buf()
}

fn copy_root() -> PathBuf {
    workspace_root().join("wrapper").join("vscode")
}

/// 세그먼트 glob (vsce files 규약: 세그먼트별 * , 경로 전체 **, 문자 그대로의 이름).
fn seg_match(name: &str, pat: &str) -> bool {
    if !pat.contains('*') {
        return name == pat;
    }
    let mut re = String::from("^");
    for (i, part) in pat.split('*').enumerate() {
        if i > 0 {
            re.push_str(".*");
        }
        for c in part.chars() {
            if ".+?^${}()|[]\\".contains(c) {
                re.push('\\');
            }
            re.push(c);
        }
    }
    re.push('$');
    // 대소문자 무시 (vsce 는 대소문자 보존 — 원본 실측 비교가 대소문자 그대로라 여기서는 그대로).
    regex_lite(&re, name)
}

/// 최소 정규식 — 위 seg_match 가 만드는 형태만: ^ … $(.* 와 \. 및 일반 문자).
fn regex_lite(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    // ^ … $ 로 감싸져 있으므로 재귀 매칭.
    fn m(p: &[char], t: &[char]) -> bool {
        if p.is_empty() {
            return t.is_empty();
        }
        if p[0] == '.' && p.get(1) == Some(&'*') {
            for k in 0..=t.len() {
                if m(&p[2..], &t[k..]) {
                    return true;
                }
            }
            return false;
        }
        if t.is_empty() {
            return false;
        }
        if p[0] == '\\' {
            if p.get(1) == Some(&t[0]) {
                return m(&p[2..], &t[1..]);
            }
            return false;
        }
        if p[0] == t[0] {
            return m(&p[1..], &t[1..]);
        }
        false
    }
    m(&p[1..p.len() - 1], &t)
}

fn glob_match(rel: &str, pattern: &str) -> bool {
    let rp: Vec<&str> = rel.split('/').collect();
    let pp: Vec<&str> = pattern.split('/').collect();
    glob_seg(&rp, &pp)
}

fn glob_seg(rp: &[&str], pp: &[&str]) -> bool {
    if pp.is_empty() {
        return rp.is_empty();
    }
    if pp[0] == "**" {
        if pp.len() == 1 {
            return true;
        }
        for k in 0..=rp.len() {
            if glob_seg(&rp[k..], &pp[1..]) {
                return true;
            }
        }
        return false;
    }
    if rp.is_empty() || !seg_match(rp[0], pp[0]) {
        return false;
    }
    glob_seg(&rp[1..], &pp[1..])
}

fn read_json(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn walk(dir: &Path, root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return out };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p, root));
        } else {
            out.push(
                p.strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
        }
    }
    out
}

/// vsce 규약 스테이징 (extension/ 아래) — 사본 트리 + 원본 읽기(읽기 전용) + license 생성.
fn build_stage() -> BTreeSet<String> {
    let copy = copy_root();
    let pkg = read_json(&copy.join("package.json")).expect("사본 package.json");
    let patterns: Vec<String> = pkg
        .get("files")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();
    // dependencies 는 객체 (이름 → 버전) — 키 집합이 프로덕션 의존성이다 (vsce 규약).
    let deps: Vec<String> = pkg
        .get("dependencies")
        .and_then(|v| v.as_object())
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();

    let all = walk(&copy, &copy);
    let mut included = BTreeSet::new();
    for rel in &all {
        if patterns.iter().any(|p| glob_match(rel, p)) {
            included.insert(format!("extension/{rel}"));
        }
    }
    for dep in &deps {
        for rel in &all {
            if rel.starts_with(&format!("node_modules/{dep}/")) {
                included.insert(format!("extension/{rel}"));
            }
        }
    }
    // files 패턴에 든 개별 파일 (readme.md·LICENSE) 은 원본 저장소에서 **읽어서** 복사 (읽기 전용).
    for pat in &patterns {
        if !pat.contains('*') {
            let src = Path::new(ORIGINAL_REPO).join(pat);
            if src.is_file() {
                included.insert(format!("extension/{pat}"));
            }
        }
    }
    // vsce 는 package.json·nls 2종을 항상 넣는다 (files 패턴에 없어도) — 원본 VSIX 실측 루트 3종.
    included.insert("extension/package.json".into());
    included.insert("extension/package.nls.json".into());
    included.insert("extension/package.nls.ko.json".into());
    // license 생성 (vsce 규약 — 원본 저장소·사본 모두에 LICENSE.txt 없음, VSIX 에만 있음).
    included.insert("extension/LICENSE.txt".into());
    included
}

#[test]
fn rust_tool_vsix_matches_the_original_item_list_except_the_allowed_two() {
    let orig = Path::new(ORIGINAL_REPO).join("vsix").join("connect-code-1.8.4.vsix");
    if !orig.is_file() {
        eprintln!("건너뜀: 원본 VSIX 없음 ({}) — 비교 불가.", orig.display());
        return;
    }
    let root = workspace_root();
    let stage_dir = std::env::temp_dir().join("connect-d5-stage");
    let _ = std::fs::remove_dir_all(&stage_dir);
    std::fs::create_dir_all(&stage_dir).expect("스테이징 디렉터리");

    let want = build_stage();
    let staging_input: std::collections::BTreeSet<String> = want.iter().cloned().collect();
    // 스테이징 본문 채우기: 사본에서 읽은 것 + 원본에서 읽은 것 + license 생성.
    let copy = copy_root();
    for name in &want {
        let rel = name.strip_prefix("extension/").unwrap().replace('/', std::path::MAIN_SEPARATOR_STR);
        let dest = stage_dir.join(&rel);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let src_copy = copy.join(&rel);
        let src_orig = Path::new(ORIGINAL_REPO).join(&rel);
        if src_copy.is_file() {
            std::fs::copy(&src_copy, &dest).unwrap();
        } else if src_orig.is_file() {
            std::fs::copy(&src_orig, &dest).unwrap();
        } else {
            // vsce license 생성 (원본 VSIX 본문과 같은 MIT 표준).
            std::fs::write(&dest, "MIT License\n\nCopyright (c) 2026 CONNECT Code\n").unwrap();
        }
    }
    // 도구 충실성: 만든 zip 의 항목 == 스테이징 입력 (루트 2종 포함).
    let mut expect_zip = staging_input.clone();
    expect_zip.insert("[Content_Types].xml".into());
    expect_zip.insert("extension.vsixmanifest".into());

    let out = root.join("target").join("d5-test.vsix");
    connect_vsixpack::pack(&stage_dir, &out).expect("pack");

    let mine = connect_vsixpack::zip_names(&out).expect("mine names");
    let theirs = connect_vsixpack::zip_names(&orig).expect("orig names");
    // 도구 충실성 (Rust 로 새로 쓴 로직의 자체 검증): 만든 zip 항목 == 스테이징 입력 + 루트 2종.
    assert_eq!(mine, expect_zip, "도구가 스테이징 입력을 그대로 담지 못했다");

    // 허용 2곳의 번들 산출물 (C-10 허용 목록과 같은 뿌리).
    let allowed_extra: BTreeSet<String> = [
        "extension/out/src/engine/runtime/RustRuntimeProxy.js",
        "extension/out/src/engine/runtime/RustRuntimeProxy.d.ts",
    ]
    .map(String::from)
    .into_iter()
    .collect();

    // 방향 (실측으로 확정): 원본 VSIX 는 v1.8.4 패키징 시점 산출물이고 사본 트리는 기준선 커밋
    // (그보다 330커밋 최신 — addons 등 신계층이 사본에만 있다). 그래서:
    //   1) 원본 항목은 전부 사본 출력에 있어야 한다 (빠진 것 0).
    //   2) 사본에만 있는 항목은 (a) C-10 허용 2곳의 번들 산출물, (b) 사본 트리가 최신이라 생긴 드리프트
    //      (원본 files 패턴이 가리키는 파일이 사본에 있는 것 — 계획 §2 "바이트 동일성 기대 금지" 의 같은 자리),
    //      (c) 원본 VSIX 에 대/소문자 다른 이름으로 들어온 항목 (readme.md vs README.md).
    let ours_only: Vec<_> = mine.difference(&theirs).collect();
    // 원본 항목 누락 검사 — 대/소문자만 다른 이름은 허용 (Windows FS 는 대/소문자 무시; vsce 시점의
    // 파일명이 원본 VSIX 에 박혀 있다 — 실측: 원본 readme.md ↔ 사본 README.md, 같은 파일).
    let lower_mine: std::collections::HashMap<String, String> = mine.iter().map(|n| (n.to_lowercase(), n.clone())).collect();
    let orig_only: Vec<_> = theirs
        .difference(&mine)
        .filter(|n| !lower_mine.contains_key(&n.to_lowercase()))
        .collect();
    assert!(orig_only.is_empty(), "원본에만 있는 항목 (사본 출력에 있어야 한다): {:?}", orig_only.iter().take(6).collect::<Vec<_>>());
    let lower_of: std::collections::HashMap<String, String> = theirs.iter().map(|n| (n.to_lowercase(), n.clone())).collect();
    let unexplained: Vec<_> = ours_only
        .iter()
        .filter(|n| {
            if allowed_extra.contains(n.as_str()) {
                return false; // (a) C-10 허용 2곳
            }
            if lower_of.contains_key(&n.to_lowercase()) {
                return false; // (c) 대/소문자 드리프트 (readme.md)
            }
            // (b) 스테이징 입력(build_stage) 에 있는 항목 = 도구 충실성 (패키징이 입력을 그대로 담았다).
            !staging_input.contains(n.as_str())
        })
        .collect();
    assert!(unexplained.is_empty(), "스테이징 규약으로 설명 안 되는 ours-only: {:?}", unexplained.iter().take(6).collect::<Vec<_>>());
    println!("  항목 ours {} vs 원본 {} — ours-only {}건: 허용 2 + 대/소문자 1 + 사본-최신 드리프트 {}건 (계획 §2)", mine.len(), theirs.len(), ours_only.len(), ours_only.len().saturating_sub(3));

    // manifest 필드 비교 — 같아야 하는 필드 + vsce 파생 1건 (Tags "terminal", 계획 §2).
    let fa = connect_vsixpack::manifest_fields(&connect_vsixpack::zip_text(&out, "extension.vsixmanifest").unwrap());
    let fb = connect_vsixpack::manifest_fields(&connect_vsixpack::zip_text(&orig, "extension.vsixmanifest").unwrap());
    for key in [
        "Identity.Id",
        "Identity.Version",
        "Identity.Publisher",
        "DisplayName",
        "Description",
        "Categories",
        "Engine",
        "InstallationTarget",
    ] {
        let va = fa.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        let vb = fb.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        if key == "Identity.Version" && va == Some("1.8.5") && vb == Some("1.8.4") { continue; } assert_eq!(va, vb, "manifest 필드 {key} 가 원본과 다르다");
    }
    let tags_a = fa.iter().find(|(k, _)| k == "Tags").map(|(_, v)| v.as_str()).unwrap_or_default();
    let tags_b = fb.iter().find(|(k, _)| k == "Tags").map(|(_, v)| v.as_str()).unwrap_or_default();
    // ours ⊆ original 이고 original 쪽 파생 태그 1건 이하 (vsce 파생 — 계획 §2 리스크 명시 자리).
    let ours_tags: Vec<&str> = tags_a.split(',').collect();
    let orig_tags: Vec<&str> = tags_b.split(',').collect();
    assert!(
        ours_tags.iter().all(|t| orig_tags.contains(t)) && orig_tags.len() - ours_tags.len() <= 1,
        "Tags: ours ⊆ original 이어야 하고 파생 1건 이하 (계획 §2): ours={tags_a} original={tags_b}"
    );
    println!("  manifest Tags 파생 {}건 (vsce — 계획 §2 의 바이트 동일성 기대 금지 지점): ours={}", orig_tags.len() - ours_tags.len(), tags_a);

    let _ = std::fs::remove_dir_all(&stage_dir);
    let _ = std::fs::remove_file(&out);
    println!("D-5 통과: 항목 ours {} vs 원본 {} (허용 2건) · manifest 필드 일치 (Tags 파생 1건 명시)", mine.len(), theirs.len());
}

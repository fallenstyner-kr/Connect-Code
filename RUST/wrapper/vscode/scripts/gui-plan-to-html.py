#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
GUI_Plan/*.md  ->  GUI_Plan_html/*.html 일괄 변환 스크립트

기능:
- markdown-it 기반 렌더링 (테이블, 취소선, autolink, raw html 지원)
- 체크박스(- [ ] / - [x]) 스타일 변환
- 문서 내 목차(TOC) + 섹션 앵커
- 좌측 문서 내비게이션(그룹화/검색), 이전/다음 문서 페이저
- 코드 블록 언어 라벨 + 복사 버튼
- 다크/라이트 테마, 읽기 진행률, 맨 위로 버튼
- index.html 대시보드(문서 카드 그리드) 생성

사용법:  python scripts/gui-plan-to-html.py
의존성:  pip install markdown-it-py
"""

import html as html_mod
import re
import sys
from pathlib import Path

# Windows 콘솔(cp949)에서도 유니코드 출력 가능하도록 재구성
for _stream in (sys.stdout, sys.stderr):
    try:
        _stream.reconfigure(encoding="utf-8", errors="replace")
    except Exception:
        pass

from markdown_it import MarkdownIt

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "GUI_Plan"
OUT = ROOT / "GUI_Plan_html"

# ---------------------------------------------------------------------------
# 문서 그룹 구성 (파일 이름 stem 기준, 표시 순서)
# ---------------------------------------------------------------------------
GROUPS = [
    ("개요 · 기초 계획", [
        "00-README",
        "01-product-requirements-and-scope",
        "02-current-architecture-and-gap",
        "03-technology-decisions",
        "04-target-architecture-and-process-model",
        "05-core-host-decoupling-plan",
    ]),
    ("기능 설계 — Code · Cowork", [
        "06-code-tab-functional-plan",
        "07-cowork-domain-and-storage-plan",
        "08-cowork-document-plan",
        "09-cowork-image-plan",
    ]),
    ("계약 · 설정 · 보안", [
        "10-ipc-api-and-event-contract",
        "11-settings-secrets-and-migration-plan",
        "12-security-and-permission-plan",
    ]),
    ("품질 · 패키징 · 릴리스", [
        "13-testing-and-quality-plan",
        "14-windows-packaging-release-plan",
        "15-phased-roadmap-and-work-packages",
        "16-deployment-operations-and-support-plan",
        "17-risk-register-and-final-acceptance",
    ]),
    ("구현 상세 · 점검", [
        "18-file-by-file-change-map",
        "19-claude-cowork-ux-homage-spec",
        "20-gap-analysis-and-supplements",
        "21-cowork-state-ipc-error-contracts",
        "22-master-checklist-and-release-runbook",
        "23-supplement-cowork-deep-dive-and-implementation-details",
        "24-claude-cowork-research-and-product-alignment",
        "25-adr-018-b11-cw019-lsp-decisions",
        "25-deployability-gap-audit-and-corrections",
    ]),
    ("구현 보고서", [
        "26-implementation-completion-report",
        "27-implementation-progress-report-2026-07-29",
        "28-final-implementation-report-2026-07-29",
        "29-feature-completion-report-2026-07-30",
        "30-verification-audit-and-corrections-2026-07-30",
    ]),
    ("UX · 설정 확장", [
        "31-onboarding-and-full-settings-implementation-plan",
        "32-gui-layout-and-full-settings-parameterization-plan",
        "33-shell-layout-redesign-and-full-settings-parity-plan",
        "34-agent-ipc-message-envelope-and-request-lifecycle-plan",
        "35-release-gate-waivers",
        "36-release-notes-and-known-limitations",
        "37-provider-cowork-history-layout-startup-refinement-plan",
    ]),
    ("MCP · 도구 확장", [
        "38-built-in-mcp-server-suite-plan",
        "39-cowork-capability-manifest-router-and-expansion-plan",
        "40-pptx-xlsx-mcp-sidecar-installation-activation-plan",
        "41-code-workspace-unified-pane-and-tab-management-plan",
        "42-local-mcp-execution-plan",
        "43-native-builtin-tools-plan",
        "44-structural-untangling-plan",
        "45-local-stdio-mcp-architecture",
        "46-unified-detailed-logging-plan",
    ]),
    ("상태 분석 부록", [
        "active-state-behavior-definition",
        "active-state-requirements-extracted",
        "phase-1-analysis-result",
    ]),
]


def esc(s: str) -> str:
    return html_mod.escape(s, quote=True)


# ---------------------------------------------------------------------------
# 마크다운 전처리: 체크박스 → 스타일 span (펜스 내부 제외)
# ---------------------------------------------------------------------------
FENCE_RE = re.compile(r"^\s{0,3}(```|~~~)")
TASK_RE = re.compile(r"^(\s*(?:[-*+]|\d+[.)])\s+)\[([ xX])\]\s+(.*)$")
FENCE_OPEN_RE = re.compile(r"^\s{0,3}(`{3,}|~{3,})\s*(\S*)\s*$")


def _taskify(line: str) -> str:
    m = TASK_RE.match(line)
    if not m:
        return line
    marker, state, rest = m.groups()
    cls = "cb-done" if state.lower() == "x" else "cb-open"
    return f'{marker}<span class="cb {cls}" aria-hidden="true"></span> {rest}'


def preprocess_tasks(src: str) -> str:
    """체크박스 → 스타일 span 변환.

    추가: ```text / ``` (언어 없음) 펜스 안에 체크리스트가 2개 이상 있으면
    펜스를 해제하고 실제 마크다운 리스트로 풀어 렌더링 가시성을 높인다.
    """
    lines = src.split("\n")
    out = []
    i = 0
    n = len(lines)
    while i < n:
        line = lines[i]
        m = FENCE_OPEN_RE.match(line)
        if not m:
            out.append(_taskify(line))
            i += 1
            continue
        fence_char = m.group(1)[0]
        fence_len = len(m.group(1))
        lang = (m.group(2) or "").lower()
        # 펜스 본문 수집
        body = []
        j = i + 1
        closed = False
        while j < n:
            l2 = lines[j]
            stripped = l2.strip()
            if (stripped.startswith(fence_char * fence_len)
                    and set(stripped) == {fence_char}):
                closed = True
                break
            body.append(l2)
            j += 1
        if not closed:
            # 닫히지 않은 펜스: 원문 유지
            out.append(line)
            i += 1
            continue
        task_lines = sum(1 for b in body if TASK_RE.match(b))
        if lang in ("", "text", "md", "markdown") and task_lines >= 2:
            # 펜스 해제 → 실제 체크리스트로 렌더링
            out.append("")
            for b in body:
                out.append(_taskify(b))
            out.append("")
        else:
            out.append(line)
            out.extend(body)
            out.append(lines[j])
        i = j + 1
    return "\n".join(out)


# ---------------------------------------------------------------------------
# 인라인 텍스트 정리 / 슬러그
# ---------------------------------------------------------------------------
def clean_inline(text: str) -> str:
    t = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", text)   # [text](url) -> text
    t = re.sub(r"!\[([^\]]*)\]\([^)]*\)", r"\1", t)      # image
    t = re.sub(r"[*_`~]", "", t)                          # emphasis markers
    t = re.sub(r"<[^>]+>", "", t)                         # raw html tags
    return t.strip()


def slugify(text: str, seen: dict) -> str:
    s = text.strip().lower()
    s = re.sub(r"[^\w\s-]", "", s, flags=re.UNICODE)
    s = re.sub(r"\s+", "-", s).strip("-")
    base = s or "section"
    if base not in seen:
        seen[base] = 1
        return base
    seen[base] += 1
    return f"{base}-{seen[base]}"


# ---------------------------------------------------------------------------
# 문서 파싱
# ---------------------------------------------------------------------------
def make_md() -> MarkdownIt:
    return MarkdownIt("commonmark", {"html": True}).enable("table").enable("strikethrough")


def heading_open_rule(renderer, tokens, idx, options, env):
    tok = tokens[idx]
    slug = env["slugs"][env["hidx"]]
    env["hidx"] += 1
    return f'<{tok.tag} id="{slug}">'


class Doc:
    def __init__(self, stem: str):
        self.stem = stem
        self.fname = stem + ".md"
        self.html_name = stem + ".html"
        self.group = ""
        self.num = ""
        m = re.match(r"^(\d+)-", stem)
        self.num = m.group(1) if m else ""
        self.title = stem
        self.summary = ""
        self.chars = 0
        self.minutes = 1
        self.h2_count = 0
        self.task_count = 0
        self.headings = []      # (level, text, slug)
        self.body_html = ""
        self.badge = "Plan"


def classify_badge(stem: str, title: str) -> str:
    s = (stem + " " + title).lower()
    if "readme" in s:
        return "Overview"
    if "adr" in s:
        return "ADR"
    if "checklist" in s or "runbook" in s:
        return "Checklist"
    if "report" in s:
        return "Report"
    if "audit" in s or "verification" in s or "corrections" in s or "waiver" in s:
        return "Audit"
    if "research" in s or "alignment" in s:
        return "Research"
    if "spec" in s or "homage" in s:
        return "Spec"
    if "notes" in s:
        return "Notes"
    if "analysis" in s or "gap" in s or "extracted" in s or "definition" in s:
        return "Analysis"
    if "architecture" in s:
        return "Architecture"
    return "Plan"


def parse_doc(stem: str) -> Doc:
    doc = Doc(stem)
    raw = (SRC / doc.fname).read_text(encoding="utf-8-sig")
    src = preprocess_tasks(raw)

    md = make_md()
    md.add_render_rule("heading_open", heading_open_rule)

    # 1) 토큰 순회: 제목 목록 + 슬러그 계산
    tokens = md.parse(src)
    seen = {}
    headings = []
    h1_title = None
    first_para = None
    first_quote = None
    i = 0
    while i < len(tokens):
        t = tokens[i]
        if t.type == "heading_open":
            inline = tokens[i + 1]
            text = clean_inline(inline.content)
            slug = slugify(text, seen)
            level = int(t.tag[1:])
            headings.append((level, text, slug))
            if level == 1 and h1_title is None:
                h1_title = text
        elif t.type == "paragraph_open" and first_para is None:
            inline = tokens[i + 1]
            txt = clean_inline(inline.content)
            if len(txt) >= 30:
                first_para = txt
        elif t.type == "blockquote_open" and first_quote is None:
            # blockquote 내 첫 inline 텍스트 수집
            j = i + 1
            while j < len(tokens) and tokens[j].type != "blockquote_close":
                if tokens[j].type == "inline":
                    txt = clean_inline(tokens[j].content)
                    if len(txt) >= 30:
                        first_quote = txt
                        break
                j += 1
        i += 1

    doc.title = h1_title or stem
    doc.headings = headings
    doc.summary = (first_para or first_quote or "")
    if len(doc.summary) > 170:
        doc.summary = doc.summary[:167].rstrip() + "…"

    plain = re.sub(r"\s+", "", raw)
    doc.chars = len(plain)
    doc.minutes = max(1, round(doc.chars / 900))
    doc.h2_count = sum(1 for lv, _, _ in headings if lv == 2)
    doc.task_count = len(re.findall(r"^\s*(?:[-*+]|\d+[.)])\s+\[[ xX]\]", raw, flags=re.M))
    doc.badge = classify_badge(stem, doc.title)

    # 2) 렌더링
    env = {"slugs": [h[2] for h in headings], "hidx": 0}
    body = md.render(src, env)
    body = postprocess_html(body, doc)
    doc.body_html = body
    return doc


# ---------------------------------------------------------------------------
# 렌더 후처리: 앵커/코드블록/테이블/링크/블록쿼트
# ---------------------------------------------------------------------------
def postprocess_html(body: str, doc: Doc) -> str:
    # (a) h2~h6 앵커 링크 추가
    def add_anchor(m):
        tag, slug, inner = m.group(1), m.group(2), m.group(3)
        return f'<{tag} id="{slug}">{inner}<a class="hanchor" href="#{slug}" aria-label="섹션 링크">#</a></{tag}>'

    body = re.sub(r'<(h[2-6]) id="([^"]+)">(.*?)</\1>', add_anchor, body, flags=re.S)

    # (b) 코드 블록 → 헤더(언어 라벨 + 복사 버튼) 포함 래퍼
    def code_wrap(m):
        lang = m.group(1) or ""
        code = m.group(2)
        label = esc(lang) if lang else "code"
        cls = f' class="language-{esc(lang)}"' if lang else ""
        return (
            '<div class="codeblock">'
            f'<div class="code-head"><span class="code-lang">{label}</span>'
            '<button class="copy-btn" type="button">복사</button></div>'
            f"<pre><code{cls}>{code}</code></pre>"
            "</div>"
        )

    body = re.sub(
        r'<pre><code(?: class="language-([^"]+)")?>(.*?)</code></pre>',
        code_wrap, body, flags=re.S,
    )

    # (c) 테이블 가로 스크롤 래퍼
    body = body.replace("<table>", '<div class="table-wrap"><table>')
    body = body.replace("</table>", "</table></div>")

    # (d) 링크 정리: .md → .html (존재하는 문서만), 외부 링크 새 탭
    def fix_link(m):
        href = m.group(1)
        inner = m.group(2)
        if re.match(r"^[a-z][a-z0-9+.-]*:", href, flags=re.I) and not href.startswith("file:"):
            if href.startswith(("http://", "https://")):
                return f'<a href="{esc(href)}" target="_blank" rel="noopener">{inner}</a>'
            return m.group(0)
        if href.startswith("#"):
            return m.group(0)
        anchor = ""
        path_part = href
        if "#" in href:
            path_part, anchor = href.split("#", 1)
            anchor = "#" + anchor
        if path_part.endswith(".md"):
            target = (SRC / path_part)
            if target.exists():
                return f'<a href="{esc(target.stem + ".html" + anchor)}">{inner}</a>'
            # GUI_Plan 밖 상대 경로(예: ../gui_replace/...) — 원본 없으면 표시
            return f'<a href="{esc(href)}" class="md-broken" title="원본 마크다운 파일 없음">{inner}</a>'
        return m.group(0)

    body = re.sub(r'<a href="([^"]*)">(.*?)</a>', fix_link, body, flags=re.S)

    # (e) 블록쿼트: **[ 로 시작하면 알림 스타일
    body = re.sub(
        r"<blockquote>\s*<p><strong>\[",
        '<blockquote class="bq-alert"><p><strong>[',
        body,
    )
    return body


# ---------------------------------------------------------------------------
# 목차(플랫 + 레벨 인덴트)
# ---------------------------------------------------------------------------
def build_toc_html(doc: Doc) -> str:
    items = [(lv, tx, sl) for lv, tx, sl in doc.headings if 2 <= lv <= 4]
    if len(items) < 2:
        return ""
    lis = []
    for lv, text, slug in items:
        cls = {2: "t2", 3: "t3", 4: "t4"}[lv]
        lis.append(f'<li class="{cls}"><a href="#{slug}" data-spy="{slug}">{esc(text)}</a></li>')
    return '<div class="toc-title">목차</div><ul class="toc-flat">' + "".join(lis) + "</ul>"


# ---------------------------------------------------------------------------
# 내비게이션
# ---------------------------------------------------------------------------
def build_nav(docs_by_stem: dict, active_stem: str | None) -> str:
    parts = ['<nav class="nav" id="docnav">']
    parts.append('<input id="navfilter" class="navfilter" type="search" placeholder="문서 검색…" autocomplete="off" spellcheck="false">')
    for group, stems in GROUPS:
        parts.append('<div class="nav-group">')
        parts.append(f'<div class="nav-label">{esc(group)}</div>')
        parts.append("<ul>")
        for stem in stems:
            d = docs_by_stem[stem]
            act = " active" if stem == active_stem else ""
            chip = f'<span class="chip">{d.num}</span>' if d.num else '<span class="chip chip-dot">•</span>'
            parts.append(
                f'<li class="nav-item{act}"><a href="{d.html_name}" title="{esc(d.fname)}">{chip}'
                f'<span class="nav-t">{esc(d.title)}</span></a></li>'
            )
        parts.append("</ul></div>")
    parts.append("</nav>")
    return "".join(parts)


def build_pager(docs_order: list, idx: int) -> str:
    prev_doc = docs_order[idx - 1] if idx > 0 else None
    next_doc = docs_order[idx + 1] if idx < len(docs_order) - 1 else None
    left = (
        f'<a class="pg pg-prev" href="{prev_doc.html_name}"><span class="pg-k">← 이전 문서</span>'
        f'<span class="pg-t">{esc(prev_doc.title)}</span></a>'
        if prev_doc else '<span class="pg-empty"></span>'
    )
    right = (
        f'<a class="pg pg-next" href="{next_doc.html_name}"><span class="pg-k">다음 문서 →</span>'
        f'<span class="pg-t">{esc(next_doc.title)}</span></a>'
        if next_doc else '<span class="pg-empty"></span>'
    )
    return f'<nav class="pager">{left}{right}</nav>'


# ---------------------------------------------------------------------------
# CSS / JS 템플릿
# ---------------------------------------------------------------------------
CSS = r"""
:root{
  --bg:#f3f5fa; --panel:#ffffff; --panel-2:#f8fafd; --text:#1b2333; --muted:#5c6579;
  --border:#e2e7f0; --border-2:#d5dcea;
  --accent:#4356e0; --accent-2:#7c3aed; --accent-soft:#edeffc; --accent-text:#3343c4;
  --code-bg:#0e1526; --code-head:#161f36; --code-text:#dbe4ff;
  --inline-code-bg:#e9edf8; --inline-code-text:#31419e;
  --bq-bg:#f6f8fd; --alert-bg:#fff8ec; --alert-border:#e8a33d;
  --shadow:0 1px 2px rgba(16,24,40,.06),0 8px 24px -12px rgba(16,24,40,.12);
  --topbar-h:56px;
  color-scheme:light;
}
[data-theme="dark"]{
  --bg:#0a0f1d; --panel:#101830; --panel-2:#0d1426; --text:#e6eaf4; --muted:#98a2ba;
  --border:#222c48; --border-2:#2b3860;
  --accent:#8b96ff; --accent-2:#b18cff; --accent-soft:#1b2350; --accent-text:#a5aeff;
  --code-bg:#0a101f; --code-head:#131b31; --code-text:#d5defa;
  --inline-code-bg:#1c2547; --inline-code-text:#aab6ff;
  --bq-bg:#111a33; --alert-bg:#2a2113; --alert-border:#c98a2e;
  --shadow:0 1px 2px rgba(0,0,0,.4),0 10px 28px -14px rgba(0,0,0,.55);
  color-scheme:dark;
}
*{box-sizing:border-box}
html{scroll-behavior:smooth}
body{
  margin:0; background:var(--bg); color:var(--text);
  font:15px/1.75 "Segoe UI","Malgun Gothic","맑은 고딕","Noto Sans KR","Apple SD Gothic Neo",-apple-system,BlinkMacSystemFont,sans-serif;
  -webkit-font-smoothing:antialiased; text-rendering:optimizeLegibility;
}
::selection{background:rgba(67,86,224,.25)}

/* ---------- 진행률 바 ---------- */
#progress{position:fixed;top:0;left:0;height:3px;width:0;z-index:60;
  background:linear-gradient(90deg,var(--accent),var(--accent-2));border-radius:0 2px 2px 0}

/* ---------- 상단 바 ---------- */
.topbar{position:fixed;top:0;left:0;right:0;height:var(--topbar-h);z-index:50;
  display:flex;align-items:center;gap:12px;padding:0 18px;
  background:color-mix(in srgb,var(--panel) 82%,transparent);backdrop-filter:blur(10px);
  border-bottom:1px solid var(--border)}
.brand{display:flex;align-items:baseline;gap:8px;font-weight:700;font-size:16px;color:var(--text);text-decoration:none;letter-spacing:-.2px}
.brand .logo{width:22px;height:22px;border-radius:7px;align-self:center;flex:none;
  background:conic-gradient(from 210deg,var(--accent),var(--accent-2),var(--accent));
  box-shadow:inset 0 0 0 2px color-mix(in srgb,var(--panel) 65%,transparent)}
.brand span{color:var(--accent-text);font-weight:600}
.top-right{margin-left:auto;display:flex;align-items:center;gap:10px}
.crumb{font-size:12.5px;color:var(--muted);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;max-width:38vw}
.iconbtn{border:1px solid var(--border);background:var(--panel-2);color:var(--text);
  width:34px;height:34px;border-radius:9px;font-size:15px;cursor:pointer;display:grid;place-items:center;transition:.15s}
.iconbtn:hover{border-color:var(--accent);color:var(--accent-text);transform:translateY(-1px)}
#navtoggle{display:none}

/* ---------- 레이아웃 ---------- */
.layout{display:grid;grid-template-columns:292px minmax(0,1fr) 248px;gap:0;
  max-width:1560px;margin:0 auto;padding-top:var(--topbar-h)}
.sidebar{position:sticky;top:var(--topbar-h);height:calc(100vh - var(--topbar-h));overflow-y:auto;
  border-right:1px solid var(--border);padding:16px 12px 40px;background:var(--panel-2)}
.content{min-width:0;padding:34px 46px 80px}
.toc{position:sticky;top:var(--topbar-h);height:calc(100vh - var(--topbar-h));overflow-y:auto;
  padding:26px 18px 40px;border-left:1px solid var(--border);font-size:13px}

/* ---------- 내비게이션 ---------- */
.navfilter{width:100%;padding:8px 12px;margin-bottom:12px;border-radius:10px;
  border:1px solid var(--border);background:var(--panel);color:var(--text);font-size:13px;outline:none}
.navfilter:focus{border-color:var(--accent);box-shadow:0 0 0 3px var(--accent-soft)}
.nav-group{margin-bottom:14px}
.nav-label{font-size:11px;font-weight:700;letter-spacing:.8px;color:var(--muted);
  text-transform:uppercase;padding:6px 10px 4px}
.nav-group ul{list-style:none;margin:0;padding:0}
.nav-item a{display:flex;gap:8px;align-items:flex-start;padding:6px 10px;border-radius:9px;
  color:var(--text);text-decoration:none;font-size:13.2px;line-height:1.45;transition:.12s;border:1px solid transparent}
.nav-item a:hover{background:var(--accent-soft);color:var(--accent-text)}
.nav-item.active a{background:var(--accent-soft);border-color:color-mix(in srgb,var(--accent) 35%,transparent);
  color:var(--accent-text);font-weight:600;box-shadow:inset 3px 0 0 var(--accent)}
.chip{flex:none;min-width:26px;text-align:center;font-size:10.5px;font-weight:700;
  padding:1px 5px;margin-top:2px;border-radius:6px;background:var(--accent-soft);color:var(--accent-text)}
.chip-dot{background:transparent;color:var(--muted)}
.nav-t{overflow-wrap:anywhere}

/* ---------- 문서 헤더 칩 ---------- */
.doc-meta{display:flex;flex-wrap:wrap;gap:8px;margin-bottom:18px}
.meta-chip{font-size:12px;padding:3px 11px;border-radius:999px;border:1px solid var(--border);
  background:var(--panel);color:var(--muted)}
.badge{font-weight:700;color:#fff;border:none}
.badge.Plan{background:#4356e0}.badge.Overview{background:#0e7490}.badge.Report{background:#15803d}
.badge.Checklist{background:#0d9488}.badge.Audit{background:#c2570b}.badge.ADR{background:#7c3aed}
.badge.Research{background:#0891b2}.badge.Spec{background:#be185d}.badge.Notes{background:#5b6472}
.badge.Analysis{background:#b45309}.badge.Architecture{background:#4f46e5}

/* ---------- 본문 ---------- */
article{max-width:880px}
article h1{font-size:30px;line-height:1.35;margin:.2em 0 .6em;letter-spacing:-.4px;font-weight:800}
article h1::after{content:"";display:block;width:64px;height:4px;margin-top:14px;border-radius:4px;
  background:linear-gradient(90deg,var(--accent),var(--accent-2))}
article h2{font-size:22px;margin:2em 0 .7em;padding-bottom:.35em;border-bottom:1px solid var(--border);letter-spacing:-.3px}
article h3{font-size:18px;margin:1.7em 0 .6em}
article h4{font-size:15.5px;margin:1.5em 0 .5em}
article h5,article h6{font-size:14px;margin:1.4em 0 .4em;color:var(--muted)}
article h2,article h3,article h4,article h5,article h6{scroll-margin-top:calc(var(--topbar-h) + 18px);font-weight:700}
.hanchor{margin-left:8px;font-size:.75em;color:var(--accent);opacity:0;text-decoration:none;transition:.15s;font-weight:600}
article h2:hover .hanchor,article h3:hover .hanchor,article h4:hover .hanchor,
article h5:hover .hanchor,article h6:hover .hanchor{opacity:.85}
article p{margin:0 0 1em}
article a{color:var(--accent-text);text-decoration:none;border-bottom:1px solid color-mix(in srgb,var(--accent) 35%,transparent)}
article a:hover{border-bottom-color:var(--accent)}
article ul,article ol{margin:0 0 1em;padding-left:1.7em}
article li{margin:.28em 0}
article li>ul,article li>ol{margin:.25em 0 .25em}
article li>p{margin:.2em 0}
hr{border:none;height:1px;margin:34px 0;
  background:linear-gradient(90deg,transparent,var(--border-2) 20%,var(--border-2) 80%,transparent)}
img{max-width:100%;border-radius:8px}
del{color:var(--muted)}
a.md-broken{color:var(--muted);border-bottom:1px dashed var(--muted);cursor:help}
kbd{font:12px/1 ui-monospace,"Cascadia Mono",Consolas,monospace;padding:3px 6px;border-radius:6px;
  border:1px solid var(--border-2);border-bottom-width:2px;background:var(--panel-2)}

/* 체크박스 */
.cb{display:inline-block;width:15px;height:15px;margin:0 7px 0 1px;vertical-align:-2px;
  border:1.6px solid var(--border-2);border-radius:4.5px;background:var(--panel);position:relative;flex:none}
.cb-done{background:var(--accent);border-color:var(--accent)}
.cb-done::after{content:"";position:absolute;left:4px;top:1px;width:4.5px;height:8.5px;
  border:solid #fff;border-width:0 2px 2px 0;transform:rotate(42deg)}

/* 인용 블록 */
blockquote{margin:0 0 1.1em;padding:12px 18px;border-left:4px solid var(--accent);
  border-radius:0 10px 10px 0;background:var(--bq-bg);color:color-mix(in srgb,var(--text) 88%,var(--muted))}
blockquote blockquote{margin-top:.6em}
blockquote p:last-child{margin-bottom:0}
blockquote.bq-alert{border-left-color:var(--alert-border);background:var(--alert-bg)}

/* 인라인 코드 */
code{font-family:ui-monospace,"Cascadia Code","Cascadia Mono",Consolas,"Malgun Gothic",monospace;
  font-size:.86em;padding:.18em .45em;border-radius:6px;background:var(--inline-code-bg);color:var(--inline-code-text)}

/* 코드 블록 */
.codeblock{margin:0 0 1.2em;border-radius:12px;overflow:hidden;background:var(--code-bg);
  border:1px solid color-mix(in srgb,var(--code-head) 80%,var(--border));box-shadow:var(--shadow)}
.code-head{display:flex;align-items:center;justify-content:space-between;
  padding:7px 14px;background:var(--code-head);border-bottom:1px solid rgba(255,255,255,.06)}
.code-lang{font:600 11px/1 ui-monospace,Consolas,monospace;letter-spacing:.8px;text-transform:uppercase;
  color:#8ea2d8;background:rgba(142,162,216,.12);padding:4px 9px;border-radius:6px}
.copy-btn{border:1px solid rgba(255,255,255,.14);background:transparent;color:#aab8e6;
  font-size:11.5px;padding:4px 11px;border-radius:7px;cursor:pointer;transition:.15s}
.copy-btn:hover{background:rgba(255,255,255,.1);color:#fff}
.codeblock pre{margin:0;padding:15px 17px;overflow:auto;line-height:1.6;max-height:640px}
.codeblock pre code{background:none;color:var(--code-text);padding:0;font-size:13px;white-space:pre}

/* 테이블 */
.table-wrap{overflow-x:auto;margin:0 0 1.2em;border:1px solid var(--border);border-radius:12px;
  background:var(--panel);box-shadow:var(--shadow)}
table{border-collapse:collapse;width:100%;font-size:13.8px}
th,td{padding:9px 14px;border-bottom:1px solid var(--border);text-align:left;vertical-align:top}
th{background:var(--panel-2);font-weight:700;white-space:nowrap;
  border-bottom:2px solid var(--border-2);position:sticky;top:0}
tbody tr:last-child td{border-bottom:none}
tbody tr:nth-child(2n){background:color-mix(in srgb,var(--panel-2) 55%,transparent)}
tbody tr:hover{background:var(--accent-soft)}
td code,th code{white-space:nowrap}

/* ---------- 목차(우측) ---------- */
.toc-title{font-size:11px;font-weight:700;letter-spacing:1px;text-transform:uppercase;
  color:var(--muted);margin-bottom:10px}
.toc-flat{list-style:none;margin:0;padding:0;border-left:1px solid var(--border)}
.toc-flat li{line-height:1.5}
.toc-flat a{display:block;padding:4px 12px;color:var(--muted);text-decoration:none;
  border-left:2px solid transparent;margin-left:-1.5px;font-size:12.8px;transition:.12s;overflow-wrap:anywhere}
.toc-flat li.t3 a{padding-left:26px;font-size:12.3px}
.toc-flat li.t4 a{padding-left:40px;font-size:12px}
.toc-flat a:hover{color:var(--accent-text)}
.toc-flat a.on{color:var(--accent-text);border-left-color:var(--accent);font-weight:600;
  background:linear-gradient(90deg,var(--accent-soft),transparent)}

/* ---------- 페이저 ---------- */
.pager{display:flex;gap:14px;margin-top:56px}
.pg{flex:1;display:flex;flex-direction:column;gap:4px;padding:14px 18px;border-radius:14px;
  border:1px solid var(--border);background:var(--panel);text-decoration:none;transition:.18s;min-width:0;box-shadow:var(--shadow)}
.pg:hover{border-color:var(--accent);transform:translateY(-2px)}
.pg-k{font-size:11.5px;font-weight:700;letter-spacing:.6px;color:var(--muted);text-transform:uppercase}
.pg-t{color:var(--text);font-weight:600;font-size:14px;overflow-wrap:anywhere;
  display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical;overflow:hidden}
.pg-next{text-align:right}
.pg-empty{flex:1}
.foot{margin-top:34px;padding-top:18px;border-top:1px solid var(--border);
  font-size:12.5px;color:var(--muted)}

/* ---------- 맨 위로 ---------- */
#totop{position:fixed;right:26px;bottom:26px;width:42px;height:42px;border-radius:12px;border:1px solid var(--border);
  background:var(--panel);color:var(--accent-text);font-size:17px;cursor:pointer;z-index:40;
  box-shadow:var(--shadow);opacity:0;pointer-events:none;transform:translateY(8px);transition:.2s}
#totop.show{opacity:1;pointer-events:auto;transform:none}
#totop:hover{border-color:var(--accent)}

/* ---------- index 대시보드 ---------- */
.hero{padding:26px 0 8px}
.hero h1{font-size:32px;margin:0 0 10px;letter-spacing:-.5px}
.hero p{color:var(--muted);margin:0 0 18px;max-width:720px}
.stats{display:flex;flex-wrap:wrap;gap:10px;margin:6px 0 8px}
.stat{background:var(--panel);border:1px solid var(--border);border-radius:12px;padding:10px 18px;box-shadow:var(--shadow)}
.stat b{display:block;font-size:20px;color:var(--accent-text);letter-spacing:-.3px}
.stat span{font-size:12px;color:var(--muted)}
.idx-group{margin:34px 0 10px}
.idx-group h2{font-size:18px;margin:0 0 14px;display:flex;align-items:center;gap:10px}
.idx-group h2::before{content:"";width:8px;height:8px;border-radius:3px;
  background:linear-gradient(135deg,var(--accent),var(--accent-2))}
.idx-group h2 .cnt{font-size:12px;color:var(--muted);font-weight:500}
.cards{display:grid;grid-template-columns:repeat(auto-fill,minmax(300px,1fr));gap:14px}
.card{display:flex;flex-direction:column;gap:8px;padding:16px 18px;border-radius:14px;
  border:1px solid var(--border);background:var(--panel);text-decoration:none;color:var(--text);
  transition:.18s;box-shadow:var(--shadow)}
.card:hover{border-color:var(--accent);transform:translateY(-3px);
  box-shadow:0 12px 30px -12px color-mix(in srgb,var(--accent) 40%,transparent)}
.card-top{display:flex;align-items:center;gap:8px}
.card-num{font-size:11px;font-weight:700;color:var(--accent-text);background:var(--accent-soft);
  padding:2px 8px;border-radius:6px}
.card h3{margin:0;font-size:15.5px;line-height:1.5;letter-spacing:-.2px;overflow-wrap:anywhere;
  display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical;overflow:hidden}
.card p{margin:0;font-size:12.8px;color:var(--muted);line-height:1.6;
  display:-webkit-box;-webkit-line-clamp:3;-webkit-box-orient:vertical;overflow:hidden}
.card-meta{margin-top:auto;display:flex;gap:10px;font-size:11.5px;color:var(--muted);
  border-top:1px dashed var(--border);padding-top:9px}
#idx-filter{max-width:420px;padding:10px 14px;border-radius:11px;border:1px solid var(--border);
  background:var(--panel);color:var(--text);font-size:14px;outline:none;margin-top:6px}
#idx-filter:focus{border-color:var(--accent);box-shadow:0 0 0 3px var(--accent-soft)}

/* ---------- 반응형 ---------- */
@media (max-width:1240px){
  .layout{grid-template-columns:280px minmax(0,1fr)}
  .toc{display:none}
}
@media (max-width:960px){
  .layout{grid-template-columns:minmax(0,1fr)}
  #navtoggle{display:grid}
  .sidebar{position:fixed;left:0;top:var(--topbar-h);bottom:0;width:300px;z-index:45;
    transform:translateX(-105%);transition:.22s ease;box-shadow:none;background:var(--panel-2)}
  .sidebar.open{transform:none;box-shadow:0 0 0 100vmax rgba(8,12,26,.45)}
  .content{padding:26px 20px 70px}
  .crumb{display:none}
  .pager{flex-direction:column}
}
@media print{
  .topbar,.sidebar,.toc,#totop,#progress,.pager,.copy-btn{display:none!important}
  .layout{display:block;padding-top:0}
  body{background:#fff}
  .codeblock,.table-wrap{box-shadow:none}
}
"""

JS = r"""
(function(){
  var d=document, root=d.documentElement;

  /* 테마 */
  var tb=d.getElementById('themebtn');
  function setTheme(t){
    root.setAttribute('data-theme',t);
    try{localStorage.setItem('sdp-guiplan-theme',t);}catch(e){}
    if(tb) tb.textContent = (t==='dark') ? '\u2600\uFE0F' : '\uD83C\uDF19';
  }
  var saved=null; try{saved=localStorage.getItem('sdp-guiplan-theme');}catch(e){}
  setTheme(saved || (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark':'light'));
  if(tb) tb.addEventListener('click',function(){
    setTheme(root.getAttribute('data-theme')==='dark'?'light':'dark');
  });

  /* 진행률 + 맨 위로 */
  var prog=d.getElementById('progress'), tt=d.getElementById('totop');
  function onScroll(){
    var h=root.scrollHeight-innerHeight;
    if(prog) prog.style.width=(h>0?(scrollY/h*100):0)+'%';
    if(tt) tt.classList.toggle('show',scrollY>600);
  }
  addEventListener('scroll',onScroll,{passive:true}); onScroll();
  if(tt) tt.addEventListener('click',function(){scrollTo({top:0,behavior:'smooth'});});

  /* 코드 복사 */
  d.querySelectorAll('.copy-btn').forEach(function(b){
    b.addEventListener('click',function(){
      var block=b.closest('.codeblock'); if(!block) return;
      var pre=block.querySelector('pre'); if(!pre) return;
      var txt=pre.innerText;
      function ok(){ b.textContent='복사됨 ✓'; setTimeout(function(){b.textContent='복사';},1400); }
      function fallback(){
        var ta=d.createElement('textarea'); ta.value=txt; ta.style.position='fixed'; ta.style.opacity='0';
        d.body.appendChild(ta); ta.select();
        try{d.execCommand('copy'); ok();}catch(e){}
        ta.remove();
      }
      if(navigator.clipboard&&navigator.clipboard.writeText){
        navigator.clipboard.writeText(txt).then(ok).catch(fallback);
      } else fallback();
    });
  });

  /* 목차 스크롤 스파이 */
  var links={};
  d.querySelectorAll('.toc-flat a[data-spy]').forEach(function(a){links[a.getAttribute('data-spy')]=a;});
  var heads=Object.keys(links).map(function(id){return d.getElementById(id);}).filter(Boolean);
  var current=null;
  function spy(){
    if(!heads.length) return;
    var y=scrollY+100, cur=heads[0];
    for(var i=0;i<heads.length;i++){ if(heads[i].offsetTop<=y) cur=heads[i]; else break; }
    if(root.scrollHeight-innerHeight-scrollY<4) cur=heads[heads.length-1];
    if(current) current.classList.remove('on');
    current=links[cur.id]||null;
    if(current) current.classList.add('on');
  }
  addEventListener('scroll',spy,{passive:true}); spy();

  /* 내비게이션 검색 필터 */
  var f=d.getElementById('navfilter');
  if(f){
    f.addEventListener('input',function(){
      var q=f.value.trim().toLowerCase();
      d.querySelectorAll('#docnav .nav-group').forEach(function(g){
        var any=false;
        g.querySelectorAll('li.nav-item').forEach(function(li){
          var hit=!q || li.textContent.toLowerCase().indexOf(q)>=0;
          li.style.display=hit?'':'none';
          if(hit) any=true;
        });
        g.style.display=any?'':'none';
      });
    });
  }

  /* index 카드 필터 */
  var cf=d.getElementById('idx-filter');
  if(cf){
    cf.addEventListener('input',function(){
      var q=cf.value.trim().toLowerCase();
      d.querySelectorAll('.idx-group').forEach(function(g){
        var any=false;
        g.querySelectorAll('.card').forEach(function(c){
          var hit=!q || c.textContent.toLowerCase().indexOf(q)>=0;
          c.style.display=hit?'':'none';
          if(hit) any=true;
        });
        g.style.display=any?'':'none';
      });
    });
  }

  /* 모바일 내비게이션 */
  var nt=d.getElementById('navtoggle'), sb=d.querySelector('.sidebar');
  if(nt&&sb){
    nt.addEventListener('click',function(e){e.stopPropagation();sb.classList.toggle('open');});
    d.addEventListener('click',function(e){
      if(sb.classList.contains('open')&&!sb.contains(e.target)&&e.target!==nt) sb.classList.remove('open');
    });
  }
})();
"""


def topbar_html(crumb: str) -> str:
    return f"""
<div id="progress"></div>
<header class="topbar">
  <button id="navtoggle" class="iconbtn" aria-label="문서 목록">☰</button>
  <a class="brand" href="index.html"><span class="logo"></span>CONNECT Code&nbsp;<span>GUI Plan</span></a>
  <div class="top-right">
    <span class="crumb">{esc(crumb)}</span>
    <button id="themebtn" class="iconbtn" aria-label="테마 전환">◐</button>
  </div>
</header>
"""


def page_html(title: str, crumb: str, nav: str, main: str, toc: str) -> str:
    return f"""<!doctype html>
<html lang="ko">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{esc(title)} · CONNECT Code GUI Plan</title>
<style>{CSS}</style>
</head>
<body>
{topbar_html(crumb)}
<div class="layout">
  <aside class="sidebar">{nav}</aside>
  <main class="content">
{main}
  </main>
  <aside class="toc">{toc}</aside>
</div>
<button id="totop" aria-label="맨 위로">↑</button>
<script>{JS}</script>
</body>
</html>
"""


def fmt_chars(n: int) -> str:
    if n >= 10000:
        return f"{n/10000:.1f}만 자"
    return f"{n:,}자"


def doc_meta_chips(doc: Doc) -> str:
    chips = [f'<span class="meta-chip badge {doc.badge}">{doc.badge}</span>']
    chips.append(f'<span class="meta-chip">📄 {esc(doc.fname)}</span>')
    chips.append(f'<span class="meta-chip">{fmt_chars(doc.chars)}</span>')
    chips.append(f'<span class="meta-chip">⏱ 약 {doc.minutes}분</span>')
    if doc.task_count:
        chips.append(f'<span class="meta-chip">☑ 체크리스트 {doc.task_count}개</span>')
    return '<div class="doc-meta">' + "".join(chips) + "</div>"


# ---------------------------------------------------------------------------
# index.html 생성
# ---------------------------------------------------------------------------
def build_index(docs_by_stem: dict, docs_order: list) -> str:
    total_chars = sum(d.chars for d in docs_order)
    total_tasks = sum(d.task_count for d in docs_order)

    cards = []
    cards.append('<div class="hero">')
    cards.append("<h1>CONNECT Code — Windows GUI 전환 계획 문서</h1>")
    cards.append("<p>VS Code 확장 + CLI 제품을 Windows 데스크톱 GUI(Electron) 제품으로 확장하기 위한 "
                 "요구사항·아키텍처·구현·검증·패키징·배포 계획과 구현 보고서 전체를 HTML로 변환한 문서 허브입니다.</p>")
    cards.append('<div class="stats">')
    cards.append(f'<div class="stat"><b>{len(docs_order)}</b><span>문서</span></div>')
    cards.append(f'<div class="stat"><b>{len(GROUPS)}</b><span>그룹</span></div>')
    cards.append(f'<div class="stat"><b>{fmt_chars(total_chars)}</b><span>전체 분량</span></div>')
    cards.append(f'<div class="stat"><b>{total_tasks:,}</b><span>체크리스트 항목</span></div>')
    cards.append("</div>")
    cards.append('<input id="idx-filter" type="search" placeholder="전체 문서 검색… (제목·내용 키워드)" autocomplete="off" spellcheck="false">')
    cards.append("</div>")

    for group, stems in GROUPS:
        cards.append('<section class="idx-group">')
        cards.append(f"<h2>{esc(group)} <span class='cnt'>{len(stems)}개 문서</span></h2>")
        cards.append('<div class="cards">')
        for stem in stems:
            d = docs_by_stem[stem]
            num = f'<span class="card-num">{d.num}</span>' if d.num else ""
            summary = esc(d.summary) if d.summary else "<em>요약 없음</em>"
            cards.append(
                f'<a class="card" href="{d.html_name}">'
                f'<div class="card-top">{num}<span class="meta-chip badge {d.badge}">{d.badge}</span></div>'
                f"<h3>{esc(d.title)}</h3>"
                f"<p>{summary}</p>"
                f'<div class="card-meta"><span>{fmt_chars(d.chars)}</span><span>⏱ 약 {d.minutes}분</span>'
                f"<span>§ 섹션 {d.h2_count}개</span></div>"
                f"</a>"
            )
        cards.append("</div></section>")

    main = "\n".join(cards)
    main += '<footer class="foot">GUI_Plan 폴더의 Markdown 문서를 자동 변환함 · scripts/gui-plan-to-html.py</footer>'
    nav = build_nav(docs_by_stem, None)
    return page_html("문서 허브", "문서 허브 · 전체 보기", nav, main, "")


# ---------------------------------------------------------------------------
# 메인
# ---------------------------------------------------------------------------
def main() -> int:
    if not SRC.is_dir():
        print(f"소스 폴더 없음: {SRC}")
        return 1
    OUT.mkdir(parents=True, exist_ok=True)

    # 그룹에 없는 md 파일 감지
    grouped_stems = {s for _, stems in GROUPS for s in stems}
    actual_stems = {p.stem for p in SRC.glob("*.md")}
    missing = actual_stems - grouped_stems
    if missing:
        print(f"[경고] 그룹에 포함되지 않은 파일: {sorted(missing)}")

    docs_by_stem = {}
    docs_order = []
    for group, stems in GROUPS:
        for stem in stems:
            if not (SRC / (stem + ".md")).exists():
                print(f"[경고] 파일 없음: {stem}.md")
                continue
            doc = parse_doc(stem)
            doc.group = group
            docs_by_stem[stem] = doc
            docs_order.append(doc)

    # 개별 문서 페이지
    for idx, doc in enumerate(docs_order):
        nav = build_nav(docs_by_stem, doc.stem)
        toc = build_toc_html(doc)
        main = doc_meta_chips(doc) + f"<article>\n{doc.body_html}\n</article>"
        main += build_pager(docs_order, idx)
        main += (f'<footer class="foot">원본: GUI_Plan/{esc(doc.fname)} · '
                 f"CONNECT Code GUI 전환 계획 문서 · 마크다운에서 자동 변환됨</footer>")
        crumb = f"{doc.group}" + (f" · {doc.num}" if doc.num else "")
        page = page_html(doc.title, crumb, nav, main, toc)
        (OUT / doc.html_name).write_text(page, encoding="utf-8")
        print(f"  ✓ {doc.html_name}")

    # index.html
    (OUT / "index.html").write_text(build_index(docs_by_stem, docs_order), encoding="utf-8")
    print("  ✓ index.html")
    print(f"\n완료: {len(docs_order)}개 문서 + index.html → {OUT}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

/**
 * Cowork Templates — Built-in templates for new Artifacts.
 *
 * Reference: GUI_Plan/23-supplement... §10.2
 * MUST NOT import vscode, electron, or DOM APIs.
 */

import type { CoworkTemplate } from "../contracts/templates.js";
import type { BlockNode } from "../contracts/document.js";
import { generateId } from "../contracts/common.js";
import { IDENTITY_TRANSFORM } from "../contracts/common.js";

// ─── Document Templates ───

function blankDoc(): BlockNode[] {
  return [
    {
      type: "paragraph",
      nodeId: generateId("node"),
      content: [{ type: "text", text: "" }],
    },
  ];
}

function reportDoc(): BlockNode[] {
  return [
    {
      type: "heading",
      nodeId: generateId("node"),
      level: 1,
      content: [{ type: "text", text: "보고서 제목" }],
    },
    {
      type: "paragraph",
      nodeId: generateId("node"),
      content: [{ type: "text", text: "작성일: ", marks: [{ type: "bold" }] }, { type: "text", text: new Date().toLocaleDateString("ko-KR") }],
    },
    {
      type: "heading",
      nodeId: generateId("node"),
      level: 2,
      content: [{ type: "text", text: "개요" }],
    },
    {
      type: "paragraph",
      nodeId: generateId("node"),
      content: [{ type: "text", text: "여기에 보고서의 개요를 작성합니다." }],
    },
    {
      type: "heading",
      nodeId: generateId("node"),
      level: 2,
      content: [{ type: "text", text: "주요 내용" }],
    },
    {
      type: "bulletList",
      nodeId: generateId("node"),
      content: [
        {
          type: "listItem",
          nodeId: generateId("node"),
          content: [{
            type: "paragraph",
            nodeId: generateId("node"),
            content: [{ type: "text", text: "첫 번째 항목" }],
          }],
        },
        {
          type: "listItem",
          nodeId: generateId("node"),
          content: [{
            type: "paragraph",
            nodeId: generateId("node"),
            content: [{ type: "text", text: "두 번째 항목" }],
          }],
        },
      ],
    },
    {
      type: "heading",
      nodeId: generateId("node"),
      level: 2,
      content: [{ type: "text", text: "결론" }],
    },
    {
      type: "paragraph",
      nodeId: generateId("node"),
      content: [{ type: "text", text: "여기에 결론을 작성합니다." }],
    },
  ];
}

function meetingMinutesDoc(): BlockNode[] {
  return [
    {
      type: "heading",
      nodeId: generateId("node"),
      level: 1,
      content: [{ type: "text", text: "회의록" }],
    },
    {
      type: "table",
      nodeId: generateId("node"),
      content: [
        {
          type: "tableRow",
          nodeId: generateId("node"),
          content: [
            {
              type: "tableCell",
              nodeId: generateId("node"),
              isHeader: true,
              content: [{ type: "paragraph", nodeId: generateId("node"), content: [{ type: "text", text: "일시" }] }],
            },
            {
              type: "tableCell",
              nodeId: generateId("node"),
              isHeader: true,
              content: [{ type: "paragraph", nodeId: generateId("node"), content: [{ type: "text", text: "참석자" }] }],
            },
            {
              type: "tableCell",
              nodeId: generateId("node"),
              isHeader: true,
              content: [{ type: "paragraph", nodeId: generateId("node"), content: [{ type: "text", text: "장소" }] }],
            },
          ],
        },
        {
          type: "tableRow",
          nodeId: generateId("node"),
          content: [
            { type: "tableCell", nodeId: generateId("node"), content: [{ type: "paragraph", nodeId: generateId("node"), content: [{ type: "text", text: "" }] }] },
            { type: "tableCell", nodeId: generateId("node"), content: [{ type: "paragraph", nodeId: generateId("node"), content: [{ type: "text", text: "" }] }] },
            { type: "tableCell", nodeId: generateId("node"), content: [{ type: "paragraph", nodeId: generateId("node"), content: [{ type: "text", text: "" }] }] },
          ],
        },
      ],
    },
    {
      type: "heading",
      nodeId: generateId("node"),
      level: 2,
      content: [{ type: "text", text: "안건" }],
    },
    {
      type: "orderedList",
      nodeId: generateId("node"),
      content: [
        {
          type: "listItem",
          nodeId: generateId("node"),
          content: [{ type: "paragraph", nodeId: generateId("node"), content: [{ type: "text", text: "안건 1" }] }],
        },
      ],
    },
    {
      type: "heading",
      nodeId: generateId("node"),
      level: 2,
      content: [{ type: "text", text: "결정 사항" }],
    },
    {
      type: "paragraph",
      nodeId: generateId("node"),
      content: [{ type: "text", text: "여기에 결정 사항을 작성합니다." }],
    },
    {
      type: "heading",
      nodeId: generateId("node"),
      level: 2,
      content: [{ type: "text", text: "실행 항목" }],
    },
    {
      type: "bulletList",
      nodeId: generateId("node"),
      content: [
        {
          type: "listItem",
          nodeId: generateId("node"),
          checked: false,
          content: [{ type: "paragraph", nodeId: generateId("node"), content: [{ type: "text", text: "실행 항목 1" }] }],
        },
      ],
    },
  ];
}

// ─── Built-in Templates ───

export const BUILTIN_TEMPLATES: CoworkTemplate[] = [
  {
    templateId: "blank-document",
    kind: "document",
    name: { ko: "빈 문서", en: "Blank Document" },
    description: { ko: "빈 문서로 시작합니다.", en: "Start with a blank document." },
    category: "blank",
    documentTemplate: {
      nodes: blankDoc(),
      defaultLocale: "ko",
    },
    builtin: true,
  },
  {
    templateId: "report",
    kind: "document",
    name: { ko: "분기 보고서", en: "Quarterly Report" },
    description: { ko: "표준 보고서 구조 템플릿입니다.", en: "Standard report structure template." },
    category: "report",
    documentTemplate: {
      nodes: reportDoc(),
      defaultLocale: "ko",
    },
    builtin: true,
  },
  {
    templateId: "meeting-minutes",
    kind: "document",
    name: { ko: "회의록", en: "Meeting Minutes" },
    description: { ko: "회의록 작성용 템플릿입니다.", en: "Template for meeting minutes." },
    category: "memo",
    documentTemplate: {
      nodes: meetingMinutesDoc(),
      defaultLocale: "ko",
    },
    builtin: true,
  },
  {
    templateId: "blank-canvas",
    kind: "image",
    name: { ko: "빈 캔버스", en: "Blank Canvas" },
    description: { ko: "빈 이미지 캔버스로 시작합니다.", en: "Start with a blank image canvas." },
    category: "blank",
    imageTemplate: {
      canvasSize: { width: 1920, height: 1080 },
      backgroundColor: { hex: "#ffffff" },
    },
    builtin: true,
  },
  {
    templateId: "social-media",
    kind: "image",
    name: { ko: "소셜 미디어 (1080×1080)", en: "Social Media (1080×1080)" },
    description: { ko: "소셜 미디어 게시물용 정사각형 캔버스입니다.", en: "Square canvas for social media posts." },
    category: "custom",
    imageTemplate: {
      canvasSize: { width: 1080, height: 1080 },
      backgroundColor: { hex: "#f0f0f0" },
    },
    builtin: true,
  },
];

/**
 * Get a built-in template by ID.
 */
export function getBuiltinTemplate(templateId: string): CoworkTemplate | undefined {
  return BUILTIN_TEMPLATES.find((t) => t.templateId === templateId);
}

/**
 * List all built-in templates, optionally filtered by kind.
 */
export function listBuiltinTemplates(kind?: "document" | "image"): CoworkTemplate[] {
  if (kind) {
    return BUILTIN_TEMPLATES.filter((t) => t.kind === kind);
  }
  return BUILTIN_TEMPLATES;
}

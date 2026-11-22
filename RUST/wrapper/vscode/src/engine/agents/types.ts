export type AgentCategory =
  | "orchestrator"
  | "readonly-advisor"
  | "research"
  | "search"
  | "media"
  | "planner"
  | "reviewer"
  | "executor";

export interface AgentDescriptor {
  id: string;
  displayName: string;
  description: string;
  category: AgentCategory;
  readonly: boolean;
  delegatable: boolean;
  preferredModel?: string;
  systemPromptHint: string;
}

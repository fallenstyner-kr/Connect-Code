import { activeProfile, type ConnectSettings } from "../config/schema.js";

export type GrpcServerState = "disabled" | "missing_dependency" | "stopped" | "running";

export interface GrpcServerStatus {
  enabled: boolean;
  state: GrpcServerState;
  dependency: { name: "@grpc/grpc-js"; available: boolean };
  host: string;
  port: number;
  activeProfileId: string;
  engine: string;
  runtime: "ConversationRuntime";
  message: string;
}

export interface GrpcHeadlessServerOptions {
  dependencyAvailable?: () => boolean;
}

const DEPENDENCY_NAME = "@grpc/grpc-js";
const DEFAULT_HOST = "127.0.0.1";
const DEFAULT_PORT = 50051;

export class GrpcHeadlessServer {
  private running = false;

  constructor(private readonly settings: ConnectSettings, private readonly options: GrpcHeadlessServerOptions = {}) {}

  status(): GrpcServerStatus {
    const enabled = this.settings.optional.grpc.enabled;
    const dependencyAvailable = this.dependencyAvailable();
    const state: GrpcServerState = !enabled ? "disabled" : dependencyAvailable ? (this.running ? "running" : "stopped") : "missing_dependency";
    const profile = activeProfile(this.settings);
    return {
      enabled,
      state,
      dependency: { name: DEPENDENCY_NAME, available: dependencyAvailable },
      host: this.settings.optional.grpc.host ?? DEFAULT_HOST,
      port: this.settings.optional.grpc.port ?? DEFAULT_PORT,
      activeProfileId: profile.id,
      engine: profile.engine,
      runtime: "ConversationRuntime",
      message: messageFor(state),
    };
  }

  async start(): Promise<GrpcServerStatus> {
    const status = this.status();
    if (status.state === "stopped") this.running = true;
    return this.status();
  }

  async stop(): Promise<GrpcServerStatus> {
    this.running = false;
    return this.status();
  }

  private dependencyAvailable(): boolean {
    if (this.options.dependencyAvailable) return this.options.dependencyAvailable();
    return isDependencyAvailable(DEPENDENCY_NAME);
  }
}

export function grpcStatus(settings: ConnectSettings): GrpcServerStatus {
  return new GrpcHeadlessServer(settings).status();
}

function messageFor(state: GrpcServerState): string {
  if (state === "disabled") return "gRPC headless server is disabled.";
  if (state === "missing_dependency") return `gRPC headless server is enabled but optional dependency ${DEPENDENCY_NAME} is not installed.`;
  if (state === "running") return "gRPC headless server is running.";
  return "gRPC headless server is enabled and ready to start.";
}

function isDependencyAvailable(name: string): boolean {
  try {
    require.resolve(name);
    return true;
  } catch {
    return false;
  }
}

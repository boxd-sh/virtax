import type { Described, GatewayId, MachineId, Matching, NodeName, Ref, SshKeyId, Update } from "./common.js";
import type { RangeName } from "./ingress.js";
import type { Machine, OciMachine } from "./machine.js";

export interface SshKey extends Described {
  readonly id: SshKeyId;
  readonly key: string;
  readonly fingerprint: string;
  readonly users?: readonly string[];
  readonly made: Date;
}

export interface SshGateway extends Described {
  readonly id: GatewayId;
  readonly range: RangeName;
  readonly address: string;
  readonly port: number;
  readonly held: NodeName;
  readonly to?: MachineId;
  readonly from?: readonly string[];
  readonly hostKey: { readonly key: string; readonly fingerprint: string };
  readonly keys: readonly SshKey[];
  readonly made: Date;
}

export interface Gateways {
  create(
    options: {
      range: RangeName;
      address?: string;
      port?: number | { from: number; to: number };
      to?: Ref<OciMachine>;
      from?: readonly string[];
      keys?: readonly { key: string; users?: readonly string[]; name?: string }[];
    } & Described,
  ): Promise<SshGateway>;
  get(gateway: Ref<SshGateway>): Promise<SshGateway>;
  list(options?: { range?: RangeName; machine?: Ref<Machine> } & Matching): Promise<SshGateway[]>;
  update: Update<SshGateway>;
  point(gateway: Ref<SshGateway>, to: Ref<OciMachine> | undefined): Promise<SshGateway>;
  allow(gateway: Ref<SshGateway>, from: readonly string[] | undefined): Promise<SshGateway>;
  authorize(gateway: Ref<SshGateway>, key: string, options?: { users?: readonly string[] } & Described): Promise<SshKey>;
  revoke(gateway: Ref<SshGateway>, key: Ref<SshKey>): Promise<void>;
  remove(gateway: Ref<SshGateway>): Promise<void>;
}

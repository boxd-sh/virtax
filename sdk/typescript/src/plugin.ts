import type { Described, Matching, PluginId, Ref, Update } from "./common.js";

export type Layer = "control" | "ingress" | "worker" | "network" | "storage" | "vmm";

export interface Plugin extends Described {
  readonly id: PluginId;
  readonly layer: Layer;
  readonly enabled: boolean;
  readonly config: Readonly<Record<string, string>>;
}

export interface Plugins {
  install(options: { layer: Layer; module: Uint8Array; config?: Readonly<Record<string, string>> } & Described): Promise<Plugin>;
  get(plugin: PluginId): Promise<Plugin>;
  list(options?: { layer?: Layer } & Matching): Promise<Plugin[]>;
  update: Update<Plugin>;
  configure(plugin: Ref<Plugin>, config: Readonly<Record<string, string>>): Promise<Plugin>;
  enable(plugin: Ref<Plugin>): Promise<Plugin>;
  disable(plugin: Ref<Plugin>): Promise<Plugin>;
  remove(plugin: Ref<Plugin>): Promise<void>;
}

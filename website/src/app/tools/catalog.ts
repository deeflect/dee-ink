import catalog from "./catalog.json";
export type Tool = keyof typeof catalog;
export type Definition = {
  name: string;
  label: string;
  group: string;
  sample: string;
  keywords?: string;
  second?: string;
  extra?: string;
  accept?: string;
};
export const tools: Record<Tool, Definition> = catalog;
export const ids = Object.keys(tools) as Tool[];
export const groups = Array.from(new Set(ids.map((id) => tools[id].group)));

// The Settings screen's pending edits: everything changed since the last
// save, sent as one batch on Save (the backend validates the merged result
// as a whole before writing anything) and dropped on Discard.
import type { Layer, ProfileDraft_Deserialize, ProfileFolder, SettingView_Serialize, SettingsEdit_Deserialize, Value } from "../../ipc/bindings";

export interface NewSource {
  name: string;
  fields: Record<string, Value>;
}

export interface Draft {
  /** key -> new value (null: remove it from the file it would go to). */
  sets: Record<string, Value>;
  /** keys whose user override is dropped. */
  reverts: string[];
  /** `${layer}|${key}` -> that layer's new items of a concatenated list. */
  items: Record<string, Value[]>;
  added: NewSource[];
  removed: string[];
  /** profile name -> the edited profile and its folder. */
  profiles: Record<string, { profile: ProfileDraft_Deserialize; folder: ProfileFolder }>;
}

export const EMPTY: Draft = { sets: {}, reverts: [], items: {}, added: [], removed: [], profiles: {} };

export function changeCount(d: Draft): number {
  return (
    Object.keys(d.sets).length +
    d.reverts.length +
    Object.keys(d.items).length +
    d.added.length +
    d.removed.length +
    Object.keys(d.profiles).length
  );
}

export const itemsKey = (layer: Layer, key: string) => `${layer}|${key}`;

/** The value the screen shows: the pending one, else the saved one. */
export function valueOf(s: SettingView_Serialize, d: Draft): Value {
  if (s.key in d.sets) return d.sets[s.key];
  if (d.reverts.includes(s.key)) return s.machineValue;
  return s.value;
}

/** One layer's items, pending or saved. */
export function itemsOf(s: SettingView_Serialize, layer: Layer, d: Draft): Value[] {
  const pending = d.items[itemsKey(layer, s.key)];
  if (pending) return pending;
  return (s.items ?? []).filter((i) => i.layer === layer).map((i) => i.value);
}

export function setValue(d: Draft, key: string, value: Value): Draft {
  return { ...d, sets: { ...d.sets, [key]: value }, reverts: d.reverts.filter((k) => k !== key) };
}

export function revert(d: Draft, key: string): Draft {
  const sets = { ...d.sets };
  delete sets[key];
  return { ...d, sets, reverts: d.reverts.includes(key) ? d.reverts : [...d.reverts, key] };
}

export function setItems(d: Draft, layer: Layer, key: string, items: Value[]): Draft {
  return { ...d, items: { ...d.items, [itemsKey(layer, key)]: items } };
}

/** The batch for `save_settings`, in an order the backend can apply. */
export function toEdits(d: Draft): SettingsEdit_Deserialize[] {
  const edits: SettingsEdit_Deserialize[] = [];
  for (const name of d.removed) edits.push({ op: "removeSource", name });
  for (const s of d.added) edits.push({ op: "addSource", name: s.name, fields: s.fields });
  for (const [key, value] of Object.entries(d.sets)) edits.push({ op: "set", key, value });
  for (const [k, items] of Object.entries(d.items)) {
    const at = k.indexOf("|");
    edits.push({ op: "setItems", layer: k.slice(0, at) as Layer, key: k.slice(at + 1), items });
  }
  for (const key of d.reverts) edits.push({ op: "revert", key });
  for (const p of Object.values(d.profiles)) edits.push({ op: "saveProfile", profile: p.profile, folder: p.folder });
  return edits;
}

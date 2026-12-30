import type { WebCopyChoice, WebCopyInventory, WebCopyOwn } from "../../lib/types";

/** What is ticked in the dialog. */
export interface Picked {
  conversations: Set<string>;
  work: boolean;
  plans: boolean;
  memory: boolean;
  instructions: boolean;
  own: Set<string>;
  knows: boolean;
}

const allOwn = (there: WebCopyInventory) => [...there.skills, ...there.agents, ...there.commands];

/** It has nothing that somebody has to look at before it goes. */
const isPlain = (one: WebCopyOwn) =>
  one.brings.length === 0 && one.not_looked === 0 && one.unusual.length === 0;

/**
 * Everything, but for what has such a warning: for that somebody has to say
 * yes, thing by thing. And nobody has said yet that they know what
 * conversations can contain.
 */
export const pickedAtFirst = (there: WebCopyInventory): Picked => ({
  conversations: new Set(there.conversations.map((one) => one.name)),
  work: true,
  plans: true,
  memory: true,
  instructions: !there.instructions_have_key,
  own: new Set(
    allOwn(there)
      .filter(isPlain)
      .map((one) => one.name),
  ),
  knows: false,
});

/** The yes to a skill is one to what was shown of it: Rust compares. */
export const choiceOf = (there: WebCopyInventory, picked: Picked): WebCopyChoice => ({
  conversations: there.conversations
    .map((one) => one.name)
    .filter((name) => picked.conversations.has(name)),
  work: picked.work,
  memory: picked.memory && there.memory.length > 0,
  plans: picked.plans,
  own: allOwn(there)
    .filter((one) => picked.own.has(one.name))
    .map(({ name, brings }) => ({ name, brings })),
  instructions: picked.instructions && there.instructions !== null,
  knows: picked.knows,
});

/** Claude writes its notes from conversations. */
export const hasWhatClaudeSaw = (choice: WebCopyChoice) =>
  choice.conversations.length > 0 || choice.memory;

export const hasKeyInInstructions = (there: WebCopyInventory, choice: WebCopyChoice) =>
  choice.instructions && there.instructions_have_key;

export const hasSomething = (choice: WebCopyChoice) =>
  choice.conversations.length > 0 || choice.memory || choice.own.length > 0 || choice.instructions;

/** Why it cannot go on, or null. */
export function whatIsMissing(
  there: WebCopyInventory,
  choice: WebCopyChoice,
  /** Files of the project can go alone. */
  hasFiles = false,
): string | null {
  if (!hasSomething(choice) && !hasFiles) return "Choose something to copy first.";
  // Rust asks for the same.
  if ((hasWhatClaudeSaw(choice) || hasKeyInInstructions(there, choice)) && !choice.knows)
    return "Confirm first that you know that passwords and keys can be in it.";
  return null;
}

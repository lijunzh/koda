// The controls under the prompt box, as Claude Code's desktop app has them:
// the model with its effort, and the mode. The model menu lists the
// thread's provider; other providers' models are under "More models", and
// picking one opens a new thread on it, since a thread keeps the provider
// it started with (as Codex's threads do, and as the TUI's /provider goes).
// A model or effort picked here is also saved as the default for new
// threads, as Codex's /model and Koda's TUI picker save it (and Claude
// Code's /model writes its default).
import { type ReactNode, useEffect, useState } from 'react';
import { reason } from './jobs';
import type { Model, ModelProviderSummary, Thread } from '../protocol/types.gen';
import { call } from './bridge';
import type { ControlsState } from './controls';
import { type Entry, MenuButton } from './Menu';
import { effortName, LOCAL_MODELS_PAGE, menuModels, modelName, otherModels } from './models';

export type Mode = 'auto' | 'plan';

const MODES: Array<{ mode: Mode; label: string; description: string }> = [
  { mode: 'auto', label: 'Auto', description: 'Koda edits and runs sandboxed commands without asking' },
  { mode: 'plan', label: 'Plan', description: 'Read only: Koda plans, and changes nothing' },
];

export function ModeMenu({ mode, onMode, onError }: { mode: Mode; onMode(mode: Mode): void; onError(message: string): void }) {
  // Read each time the menu opens: another window or the file may have changed it.
  const [review, setReview] = useState(true);
  const [opened, setOpened] = useState(0);
  useEffect(() => {
    void window.koda.autoReview().then(setReview, () => {});
  }, [opened]);
  const entries: Entry[] = [
    { type: 'heading', label: 'Mode' },
    ...MODES.map(
      (m, i): Entry => ({
        type: 'item',
        id: m.mode,
        label: m.label,
        description: m.description,
        hint: String(i + 1),
        checked: m.mode === mode,
        onPick: () => m.mode !== mode && onMode(m.mode),
      }),
    ),
  ];
  if (mode === 'auto') {
    entries.push(
      { type: 'separator' },
      {
        type: 'item',
        id: 'auto-review',
        label: 'Approve for me',
        description: 'A second model checks what needs approval, with Claude models. It costs about a cent each time',
        toggle: true,
        checked: review,
        onPick: () => void window.koda.setAutoReview(!review).then(setReview, (e: unknown) => onError(reason(e))),
      },
    );
  }
  return (
    <MenuButton label="Mode" entries={entries} up right hotkey="m" onOpen={() => setOpened((n) => n + 1)}>
      {mode === 'plan' ? 'Plan' : 'Auto'}
    </MenuButton>
  );
}

interface ModelProps {
  /** The provider the models are of. */
  provider: string;
  /** The model in use: its id, or the alias it was picked by. */
  model: string;
  alias?: string | null;
  effort?: string | null;
  onModel(model: string): void;
  onEffort(effort: string): void;
  /** A model of another provider was picked. */
  onOther(provider: string, model: string): void;
}

/** The models a provider offers; none if it can't be asked (a local server that isn't running). */
export function modelsOf(provider: string): Promise<Model[]> {
  return call('model/list', { modelProvider: provider }).then(
    (answer) => answer.data,
    () => [],
  );
}

/** How long More models waits for a local server, so that an address nothing answers at doesn't hold up the rest. */
const LOCAL_WAIT_MS = 3000;

function modelsInTime(provider: ModelProviderSummary): Promise<Model[]> {
  const listed = modelsOf(provider.id);
  if (provider.requiresApiKey) return listed;
  return Promise.race([listed, new Promise<Model[]>((resolve) => setTimeout(() => resolve([]), LOCAL_WAIT_MS))]);
}

export function ModelMenu({ provider, model, alias, effort, onModel, onEffort, onOther }: ModelProps) {
  const [models, setModels] = useState<Model[]>([]);
  // Asked again each time the menu opens: a model may have come out since.
  const [opened, setOpened] = useState(0);
  useEffect(() => setModels([]), [provider]);
  useEffect(() => {
    let live = true;
    // Without an answer, the list it had stands: a local server that has
    // stopped lists nothing.
    void modelsOf(provider).then((list) => live && list.length && setModels(list));
    return () => {
      live = false;
    };
  }, [provider, opened]);
  const { choices, current } = menuModels(models, model, alias);
  const efforts = current?.supportedReasoningEfforts ?? [];
  const shownEffort = effort ?? current?.defaultReasoningEffort ?? null;
  const entries: Entry[] = choices.map(
    (m, i): Entry => ({
      type: 'item',
      id: m.alias ?? m.id,
      label: modelName(m),
      detail: m.alias && !m.displayName ? m.id : undefined,
      hint: i < 9 ? String(i + 1) : undefined,
      checked: m === current,
      onPick: () => m !== current && onModel(m.alias ?? m.id),
    }),
  );
  if (efforts.length) {
    entries.push({ type: 'separator' });
    entries.push({
      type: 'submenu',
      id: 'effort',
      label: 'Effort',
      detail: shownEffort ? effortName(shownEffort) : undefined,
      entries: [
        { type: 'note', text: 'Higher effort means more thorough responses, but takes longer and uses more tokens.' },
        ...efforts.map(
          (e): Entry => ({
            type: 'item',
            id: e,
            label: effortName(e),
            tag:
              e === current?.defaultReasoningEffort
                ? { text: 'Recommended' }
                : e === 'max'
                  ? { text: 'Uses the most tokens', warn: true }
                  : undefined,
            checked: e === shownEffort,
            onPick: () => e !== shownEffort && onEffort(e),
          }),
        ),
      ],
    });
  }
  entries.push({ type: 'separator' });
  entries.push({
    type: 'submenu',
    id: 'more',
    label: 'More models',
    // The other providers that can be used now: a key set, or none needed.
    entries: async () => {
      const providers = (await call('modelProvider/list', {})).data as ModelProviderSummary[];
      const usable = providers.filter((p) => p.id !== provider && (p.hasApiKey || !p.requiresApiKey));
      const own = providers.find((p) => p.id === provider);
      // Asked again: `models` keeps what a local server listed before it stopped.
      const [lists, onLocal] = await Promise.all([
        Promise.all(usable.map(async (p) => ({ provider: p, models: await modelsInTime(p) }))),
        own && !own.requiresApiKey && modelsInTime(own).then((list) => list.length > 0),
      ]);
      return otherModels({
        lists,
        onLocal: Boolean(onLocal),
        onPick: onOther,
        onCopy: (command) => void navigator.clipboard.writeText(command).catch(() => {}),
        onManual: () => window.open(LOCAL_MODELS_PAGE),
      });
    },
  });
  return (
    <MenuButton label="Model" entries={entries} up right hotkey="i" onOpen={() => setOpened((n) => n + 1)}>
      {current && models.length ? modelName(current) : (alias ?? model)}
      {shownEffort && <span className="meta"> {effortName(shownEffort)}</span>}
    </MenuButton>
  );
}

interface Props {
  threadId: string;
  controls: ControlsState;
  /** The thread's folder, where a thread on another provider starts too. */
  folder: string | null;
  /** Open the thread started on another provider. */
  onOpen(thread: Thread): void;
  onError(message: string | null): void;
  /** The context meter, after the mode. */
  children?: ReactNode;
}

/** The open thread's model, effort and mode, under its prompt box. */
export function ThreadControls({ threadId, controls, folder, onOpen, onError, children }: Props) {
  const settings = controls.settings;
  if (!settings) return null;
  const update = (change: { model?: string; effort?: string }) =>
    call('thread/settings/update', { threadId, ...change }).then(
      () => {
        onError(null);
        // The thread took it: new threads start on it too.
        const saved = change.model
          ? window.koda.saveDefaultModel({ provider: settings.modelProvider, model: change.model })
          : window.koda.saveDefaultEffort(change.effort ?? null);
        void saved.then((note) => note && onError(note), (e: Error) => onError(e.message));
      },
      (e: Error) => onError(e.message),
    );
  return (
    <>
      <ModelMenu
        provider={settings.modelProvider}
        model={settings.model}
        alias={settings.alias}
        effort={settings.effort}
        onModel={(model) => void update({ model })}
        onEffort={(effort) => void update({ effort })}
        onOther={(provider, model) => {
          if (!folder) return;
          void window.koda.startThread({ folder, provider, model }).then((thread) => {
            onOpen(thread);
            void window.koda.saveDefaultModel({ provider, model }).catch((e: Error) => onError(e.message));
          }, (e: Error) => onError(e.message));
        }}
      />
      <ModeMenu
        mode={settings.mode === 'plan' ? 'plan' : 'auto'}
        onMode={(mode) => void window.koda.setMode(threadId, mode).catch((e: Error) => onError(e.message))}
        onError={onError}
      />
      {children}
    </>
  );
}

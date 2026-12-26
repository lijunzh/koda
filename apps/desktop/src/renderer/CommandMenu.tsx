// The `/` and `$` menu above the prompt box, as Claude Code's desktop app
// draws its `/` menu: sections of skills and commands, each row a name, a
// greyed argument hint and a description; the arrows move, Enter or Tab
// picks, Esc closes, and the space after a name closes it. The list itself
// is `commands.ts`.
import { type KeyboardEvent, type RefObject, useEffect, useMemo, useRef, useState } from 'react';
import { call } from './bridge';
import {
  type Command,
  type MenuItem,
  type MenuView,
  menuFor,
  pickable,
  replaceWord,
  type Skill,
  type Typed,
  typedWord,
  isNamed,
} from './commands';
import { ChevronRightIcon } from './Icons';

const USE_KEY = 'koda.skillUse';

/** How often each skill was picked here, so the menu leads with the ones used most. */
function skillUse(): Record<string, number> {
  try {
    return JSON.parse(localStorage.getItem(USE_KEY) ?? '{}') as Record<string, number>;
  } catch {
    return {};
  }
}

function usedSkill(name: string) {
  const use = skillUse();
  use[name] = (use[name] ?? 0) + 1;
  localStorage.setItem(USE_KEY, JSON.stringify(use));
}

interface Open {
  typed: Typed;
  view: MenuView;
  selected: number;
}

/**
 * A prompt box's `/` and `$` menu: the folder's skills (from `skills/list`)
 * and `commands`, which are offered only when given.
 */
export function usePromptMenu(folder: string | null | undefined, commands: readonly Command[], box: RefObject<HTMLTextAreaElement | null>) {
  const [skills, setSkills] = useState<Skill[]>([]);
  const [open, setOpen] = useState<Open | null>(null);
  const [use, setUse] = useState(skillUse);

  useEffect(() => {
    let live = true;
    if (!folder) {
      setSkills([]);
      return;
    }
    void call('skills/list', { cwds: [folder] }).then(
      (answer) => live && setSkills(pickable(answer.data.flatMap((entry) => entry.skills))),
      () => live && setSkills([]),
    );
    return () => {
      live = false;
    };
  }, [folder]);

  const sections = useMemo(
    () => (open ? menuFor(open.typed, open.view, skills, commands, (name) => use[name] ?? 0) : []),
    [open, skills, commands, use],
  );
  const items = sections.flatMap((s) => s.items);

  /** Call when the text or the cursor moved: opens, updates or closes the menu. */
  const typed = (text: string, cursor: number) => {
    const word = typedWord(text, cursor);
    setOpen((now) =>
      word ? { typed: word, view: now && now.typed.start === word.start && now.typed.sign === word.sign ? now.view : 'top', selected: 0 } : null,
    );
  };

  /** Pick `item`: a skill or command goes in the text; a "more" row shows its whole section. */
  const choose = (text: string, item: MenuItem): { text: string; cursor: number } | null => {
    if (!open) return null;
    if (item.kind === 'more') {
      setOpen({ ...open, view: item.section, selected: 0 });
      return null;
    }
    const cursor = box.current?.selectionStart ?? text.length;
    setOpen(null);
    if (item.kind === 'skill') {
      usedSkill(item.skill.name);
      setUse(skillUse());
      return replaceWord(text, open.typed.start, cursor, `$${item.skill.name}`);
    }
    return replaceWord(text, open.typed.start, cursor, `/${item.command.name}`);
  };

  /**
   * The menu's keys. Returns the new text when something was picked, `true`
   * when the key was the menu's, and `false` when the prompt box should
   * handle it.
   */
  const listKey = (e: KeyboardEvent<HTMLTextAreaElement>, text: string): { text: string; cursor: number } | boolean => {
    if (!open) return false;
    if (e.key === 'Escape') {
      setOpen(null);
      return true;
    }
    if (!items.length) return false;
    const last = items.length - 1;
    switch (e.key) {
      case 'ArrowDown':
        setOpen({ ...open, selected: open.selected >= last ? 0 : open.selected + 1 });
        return true;
      case 'ArrowUp':
        setOpen({ ...open, selected: open.selected <= 0 ? last : open.selected - 1 });
        return true;
      case 'Enter':
      case 'Tab': {
        if (e.shiftKey || e.nativeEvent.isComposing) return false;
        // Held: the press that opened this list, with `/help` say, picks nothing from it.
        if (e.repeat) return true;
        const item = items[Math.min(open.selected, last)];
        // A command typed in full is there to run: the box sends it. ⌘↩ queues instead.
        const plain = !e.metaKey && !e.ctrlKey && !e.altKey;
        if (e.key === 'Enter' && plain && item.kind === 'command' && isNamed(item.command, open.typed.query) && text.trim() === `/${open.typed.query}`) {
          setOpen(null);
          return false;
        }
        const picked = choose(text, item);
        return picked ?? true;
      }
      default:
        return false;
    }
  };

  /** Open the menu on `text` (a lone `/` or `$`) at its whole `view`: `/help` and `/skills`. */
  const show = (text: string, view: MenuView) => {
    const word = typedWord(text, text.length);
    if (word) setOpen({ typed: word, view, selected: 0 });
  };

  return { open, sections, items, skills, typed, choose, listKey, show, close: () => setOpen(null) };
}

export type PromptMenu = ReturnType<typeof usePromptMenu>;

/** The menu above the prompt box; a click picks. */
export function CommandList({ menu, onPick }: { menu: PromptMenu; onPick(item: MenuItem): void }) {
  const list = useRef<HTMLDivElement>(null);
  useEffect(() => {
    list.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [menu.open?.selected, menu.open?.view]);
  if (!menu.open) return null;
  // Nothing matches: no menu, so a path or `$HOME` is typed in peace.
  if (!menu.items.length) return null;
  let index = -1;
  const selected = Math.min(menu.open.selected, menu.items.length - 1);
  return (
    <div className="mention-list command-list" role="listbox" aria-label="Commands and skills" data-testid="command-list" ref={list}>
      {menu.sections.map((section) => (
        <div key={section.title} role="group" aria-label={section.title}>
          <div className="command-section" aria-hidden>
            {section.title}
          </div>
          {section.items.map((item) => {
            index += 1;
            const i = index;
            const key = item.kind === 'skill' ? `s:${item.skill.name}` : item.kind === 'command' ? `c:${item.command.name}` : `m:${item.section}`;
            return (
              <div
                key={key}
                role="option"
                aria-selected={i === selected}
                className={i === selected ? 'command-row selected' : 'command-row'}
                // Before the box loses focus: a click picks, and the cursor stays.
                onMouseDown={(e) => {
                  e.preventDefault();
                  onPick(item);
                }}
              >
                {item.kind === 'more' ? (
                  <>
                    <span className="command-name">{item.label}</span>
                    <span className="submenu-chevron" aria-hidden>
                      <ChevronRightIcon size={14} />
                    </span>
                  </>
                ) : item.kind === 'skill' ? (
                  <>
                    <span className="command-name">{item.skill.name}</span>
                    <span className="command-description">{item.skill.description}</span>
                  </>
                ) : (
                  <>
                    <span className="command-name">/{item.command.name}</span>
                    {item.command.argumentHint && <span className="command-hint">{item.command.argumentHint}</span>}
                    <span className="command-description">{item.command.description}</span>
                  </>
                )}
              </div>
            );
          })}
        </div>
      ))}
    </div>
  );
}

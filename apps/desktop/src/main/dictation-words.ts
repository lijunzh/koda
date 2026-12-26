// Words the recognizer should expect: it hears "Coda" and "work tree"
// otherwise. General ones of working with a coding agent, and what the page
// says of the prompt box: the project and its branch, as Claude Code hints
// its dictation. They stay on this computer, like the sound.

/** Kept short: Whisper reads about 220 tokens of hints, and these are the more part of them. */
const GENERAL = [
  'Koda', 'Codex', 'Claude Code', 'Claude', 'Haiku', 'Sonnet', 'Opus', 'Qwen', 'Gemini', 'LM Studio', 'llama.cpp',
  'agent', 'sub-agent', 'Auto mode', 'Plan mode', 'prompt', 'token', 'context window', 'sandbox', 'MCP',
  'worktree', 'branch', 'commit', 'rebase', 'merge', 'pull request', 'diff', 'lint', 'clippy', 'cargo', 'npm',
  'Rust', 'TypeScript', 'Python', 'JSON', 'regex', 'API', 'TUI', 'OAuth', 'localhost',
];

/** How many names of its own a prompt box may add, and how long each may be. */
const MOST_NAMES = 8;
const LONGEST_NAME = 80;

/** The words for a dictation in a prompt box that says `names`: its own first. */
export function dictationWords(names: unknown): string[] {
  const own = (Array.isArray(names) ? names : [])
    .filter((name): name is string => typeof name === 'string')
    .map((name) => name.replace(/\s+/g, ' ').trim())
    .filter((name) => name && name.length <= LONGEST_NAME)
    .slice(0, MOST_NAMES);
  return [...new Set([...own, ...GENERAL])];
}

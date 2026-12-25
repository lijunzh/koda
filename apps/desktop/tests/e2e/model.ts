// A scripted model for the app tests: an OpenAI-compatible server that
// streams the replies a test gives it, one per request, in order.
import http from 'node:http';
import type { AddressInfo } from 'node:net';
import { writeFileSync, mkdirSync } from 'node:fs';
import path from 'node:path';

/** A gate a test opens: a reply with `after` starts only once it is open. */
export interface Gate {
  opened: Promise<void>;
  open(): void;
}

export function gate(): Gate {
  let open!: () => void;
  const opened = new Promise<void>((resolve) => (open = resolve));
  return { opened, open };
}

/**
 * One reply: text, streamed in pieces, or a tool call; `delayMs` between
 * pieces. With `after`, the request is taken and the text waits for the gate,
 * so the turn stays running for as long as the test needs it to.
 */
export type Reply =
  | { text: string; pieces?: number; delayMs?: number; after?: Gate }
  | { tool: string; args: object };

export interface Model {
  url: string;
  /** Requests answered so far. */
  calls(): number;
  /** The bodies of the requests, in order. */
  bodies(): string[];
  close(): void;
}

const line = (chunk: object) => `data: ${JSON.stringify(chunk)}\n\n`;

export async function scriptedModel(replies: Reply[]): Promise<Model> {
  let calls = 0;
  const bodies: string[] = [];
  const server = http.createServer((req, res) => {
    if (req.method !== 'POST' || !req.url?.endsWith('/chat/completions')) {
      res.writeHead(404).end();
      return;
    }
    let body = '';
    req.setEncoding('utf8');
    req.on('data', (chunk: string) => (body += chunk));
    req.on('end', async () => {
      bodies.push(body);
      const reply = replies[calls++] ?? { text: 'All done.' };
      res.writeHead(200, { 'content-type': 'text/event-stream' });
      if ('tool' in reply) {
        res.write(
          line({
            choices: [
              {
                delta: {
                  tool_calls: [
                    { index: 0, id: `call_${calls}`, type: 'function', function: { name: reply.tool, arguments: JSON.stringify(reply.args) } },
                  ],
                },
              },
            ],
          }),
        );
        res.write(line({ choices: [{ delta: {}, finish_reason: 'tool_calls' }] }));
      } else {
        if (reply.after) {
          // The headers go now, so the server has its answer; the text waits.
          res.flushHeaders();
          await reply.after.opened;
          if (res.destroyed) return;
        }
        const pieces = reply.pieces ?? 1;
        const size = Math.ceil(reply.text.length / pieces);
        for (let i = 0; i < reply.text.length; i += size) {
          if (res.destroyed) return;
          res.write(line({ choices: [{ delta: { content: reply.text.slice(i, i + size) } }] }));
          if (reply.delayMs) await new Promise((r) => setTimeout(r, reply.delayMs));
        }
        res.write(line({ choices: [{ delta: {}, finish_reason: 'stop' }] }));
      }
      res.write(line({ choices: [], usage: { prompt_tokens: 20, completion_tokens: 5 } }));
      res.end('data: [DONE]\n\n');
    });
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { port } = server.address() as AddressInfo;
  return {
    url: `http://127.0.0.1:${port}/v1`,
    calls: () => calls,
    bodies: () => bodies.slice(),
    close: () => {
      server.close();
      // A reply still waiting at its gate holds its connection: let it go.
      server.closeAllConnections();
    },
  };
}

/** A Koda config under `home` that runs new sessions on `model`. */
export function useModel(home: string, model: Model, more = '') {
  mkdirSync(path.join(home, 'koda'), { recursive: true });
  writeFileSync(
    path.join(home, 'koda', 'config.toml'),
    [
      'model_provider = "lm-studio"',
      'model = "stub"',
      'model_context_window = 100000',
      // A suggestion would take the scripted model's next reply; the test
      // of suggestions turns them on.
      'prompt_suggestions = false',
      '',
      '[model_providers.lm-studio]',
      `base_url = "${model.url}"`,
      more,
      '',
    ].join('\n'),
  );
}

/**
 * Claude's API, as far as a session with a second model needs it: the working
 * model asks to run `touch made.txt` outside the sandbox after each prompt and
 * says "Done." after each result, and the second model, whose requests aren't
 * streamed, holds everything back.
 */
export async function claudeThatHoldsBack(): Promise<Model> {
  const bodies: string[] = [];
  const server = http.createServer((req, res) => {
    let body = '';
    req.setEncoding('utf8');
    req.on('data', (chunk: string) => (body += chunk));
    req.on('end', () => {
      if (!req.url?.endsWith('/messages')) return void res.writeHead(404).end();
      bodies.push(body);
      const asked = JSON.parse(body) as { stream?: boolean; messages: Array<{ content: unknown }> };
      const usage = { input_tokens: 1, output_tokens: 1 };
      const message = { id: 'm', type: 'message', role: 'assistant', model: 'claude', stop_sequence: null, usage };
      if (!asked.stream) {
        const text = JSON.stringify({ verdict: 'block', reason: 'you asked for a look only' });
        res.writeHead(200, { 'content-type': 'application/json' });
        return void res.end(JSON.stringify({ ...message, content: [{ type: 'text', text }], stop_reason: 'end_turn' }));
      }
      const done = JSON.stringify(asked.messages.at(-1)?.content).includes('tool_result');
      const command = { command: 'touch made.txt', outside_sandbox: true, question: 'Make the file?', reason: 'To leave a mark' };
      const block = done ? { type: 'text', text: '' } : { type: 'tool_use', id: `toolu_${bodies.length}`, name: 'Bash', input: {} };
      const delta = done ? { type: 'text_delta', text: 'Done.' } : { type: 'input_json_delta', partial_json: JSON.stringify(command) };
      const events = [
        { type: 'message_start', message: { ...message, content: [], stop_reason: null } },
        { type: 'content_block_start', index: 0, content_block: block },
        { type: 'content_block_delta', index: 0, delta },
        { type: 'content_block_stop', index: 0 },
        { type: 'message_delta', delta: { stop_reason: done ? 'end_turn' : 'tool_use', stop_sequence: null }, usage: { output_tokens: 1 } },
        { type: 'message_stop' },
      ];
      res.writeHead(200, { 'content-type': 'text/event-stream' });
      res.end(events.map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join(''));
    });
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  return {
    url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    calls: () => bodies.length,
    bodies: () => bodies.slice(),
    close: () => {
      server.close();
      server.closeAllConnections();
    },
  };
}

// The side chat's tab, laid out as Claude Code's desktop app lays out its
// side chat: the conversation, "No messages yet" until there is one, and a
// prompt box that says "Ask a quick question". What it asks (an approval, a
// question) shows above the box, as in a thread.
import type { DictationAbout } from '../main/dictation';
import { Composer } from './Composer';
import { Conversation } from './Conversation';
import { HeldBack, Requests } from './RequestCards';
import { answeredByUserOnly, asksBeforeCall, type Pending } from './requests';
import type { SideChat } from './sideChat';
import { runningTurn, type TurnView, type View } from './transcript';

const NO_TURNS: readonly TurnView[] = [];

interface Props {
  chat: SideChat;
  view: View;
  requests: Pending[];
  onAnswer(id: number | string, result: unknown): Promise<void>;
  /** What its thread is about. */
  about: DictationAbout;
}

export function SideChatPane({ chat, view, requests, onAnswer, about }: Props) {
  const transcript = chat.transcript;
  // The turns the fork inherited are the thread's: the side chat shows its own.
  const own = ownTurns(chat);
  const running = transcript ? runningTurn(transcript) : undefined;
  return (
    // Its own place for a card's keys: Esc here answers the side chat's card, not the thread's.
    <div className="side-chat" data-testid="side-chat" data-request-scope>
      {chat.error && <p className="problem">{chat.error}</p>}
      {transcript && own.turns.length > 0 ? (
        <Conversation transcript={own} view={view} commentBox={chat.id} />
      ) : (
        <p className="side-chat-empty">{chat.opening ? 'Opening a side chat…' : 'No messages yet'}</p>
      )}
      <div className="bottom">
        <Requests requests={requests} onAnswer={onAnswer} />
        {requests.length === 0 && chat.id && <HeldBack threadId={chat.id} commands={transcript?.heldBack ?? []} runningTurn={running?.id} />}
        <Composer
          // Kept as a thread's box is, under the fork's id once it exists
          // (`sideChat.ts`), so a switch away and back keeps it.
          threadId={chat.box}
          running={running}
          turns={transcript?.turns ?? NO_TURNS}
          ready={Boolean(chat.id)}
          failed={Boolean(chat.error) && !chat.id}
          waiting={requests[0]?.method ?? null}
          messageWaits={answeredByUserOnly(requests[0])}
          beforeCall={requests[0] !== undefined && asksBeforeCall(requests[0])}
          cardAbove={requests.length === 0 && Boolean(transcript?.heldBack?.length)}
          label="Side chat prompt"
          placeholder="Ask a quick question"
          prepare={chat.prepare}
          about={about}
        />
      </div>
    </div>
  );
}

/** The side chat's transcript without the turns its fork inherited from the thread. */
function ownTurns(chat: SideChat) {
  const transcript = chat.transcript ?? { threadId: '', turns: [] };
  const turns = transcript.turns.slice(chat.inherited);
  return { ...transcript, turns };
}

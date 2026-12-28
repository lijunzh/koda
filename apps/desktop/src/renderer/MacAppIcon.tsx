import type { MacApp } from '../protocol/types.gen';
import { CalendarIcon, MailIcon, MessagesIcon } from './Icons';

/** The drawing for one of the Mac's apps. */
export function MacAppIcon({ app }: { app: MacApp }) {
  const Drawing = { calendar: CalendarIcon, mail: MailIcon, messages: MessagesIcon }[app];
  return <Drawing size={16} />;
}

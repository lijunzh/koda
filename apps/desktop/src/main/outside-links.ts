// The links of a conversation that open outside the app: web pages in the
// browser, an event in Calendar, an email in Mail and a conversation in Messages. Nothing else, as a link is the model's and
// another scheme could have an app do something.

/** Calendar's link to one event, as Koda's reader writes it (`koda-server/mac/Calendar.swift`). */
const EVENT = /^ical:\/\/ekevent\/(?:\d{8}T\d{6}Z?\/)?[\w%-]+\?method=show&options=more$/;

/** Mail's link to one email, by its own id, written the same way. */
const EMAIL = /^message:\/\/%3C[\w.~%-]+%3E$/;

/** A conversation with one person: a number or an address, and nothing to say to them. */
const PERSON = /^imessage:\/\/(?:\+?\d{3,15}|[\w.+-]+@[\w.-]+)$/;

export function opensOutside(url: string): boolean {
  return url.startsWith('https://') || url.startsWith('http://') || EVENT.test(url) || EMAIL.test(url) || PERSON.test(url);
}

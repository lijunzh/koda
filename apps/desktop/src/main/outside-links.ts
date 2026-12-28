// The links of a conversation that open outside the app: web pages in the
// browser, and an event in Calendar. Nothing else, as a link is the model's and
// another scheme could have an app do something.

/** Calendar's link to one event, as Koda's reader writes it (`koda-server/mac/Reader.swift`). */
const EVENT = /^ical:\/\/ekevent\/(?:\d{8}T\d{6}Z?\/)?[\w%-]+\?method=show&options=more$/;

export function opensOutside(url: string): boolean {
  return url.startsWith('https://') || url.startsWith('http://') || EVENT.test(url);
}

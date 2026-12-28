// What Calendar keeps, through Apple's own interface to it (EventKit).
import EventKit
import Foundation

struct CalendarEntry: Encodable {
  let id: String
  let name: String
  let account: String
}

struct EventEntry: Encodable {
  let title: String
  let calendar: String
  let start: String
  let end: String
  let allDay: Bool
  let link: String
  var location: String?
  var notes: String?
  var organizer: String?
  var attendees: [String]?
  /// The user's own answer to an invitation: `accepted`, `declined`, `tentative`, `pending`.
  var answer: String?
  var canceled: Bool?
  var repeats: Bool?
}

func calendarAccess() -> String {
  let status = EKEventStore.authorizationStatus(for: .event)
  if #available(macOS 14.0, *), status == .fullAccess { return "granted" }
  switch status {
  case .notDetermined: return "notAsked"
  case .authorized: return "granted"
  default: return "refused"
  }
}

func askForCalendars() {
  let store = EKEventStore()
  let answered = DispatchSemaphore(value: 0)
  let done: (Bool, Error?) -> Void = { _, _ in answered.signal() }
  if #available(macOS 14.0, *) {
    store.requestFullAccessToEvents(completion: done)
  } else {
    store.requestAccess(to: .event, completion: done)
  }
  answered.wait()
}

func calendars() -> [CalendarEntry] {
  EKEventStore().calendars(for: .event).map {
    CalendarEntry(id: $0.calendarIdentifier, name: $0.title, account: $0.source?.title ?? "")
  }
}

/// The days are counted so, whatever calendar the Mac shows its user.
let gregorian = Calendar(identifier: .gregorian)

/// The first moment of a day written `2026-01-05`, here.
func day(_ text: String?) throws -> Date {
  let parts = (text ?? "").split(separator: "-").compactMap { Int($0) }
  guard parts.count == 3,
    let date = gregorian.date(from: DateComponents(year: parts[0], month: parts[1], day: parts[2]))
  else { throw Failure(why: "not a day: \(text ?? "none")") }
  return date
}

/// Calendar's own link to an event; of one that repeats, to that time of it.
func link(to event: EKEvent) -> String {
  var at = ""
  if event.hasRecurrenceRules || event.isDetached {
    let format = DateFormatter()
    format.locale = Locale(identifier: "en_US_POSIX")
    format.calendar = gregorian
    if event.isAllDay {
      format.dateFormat = "yyyyMMdd'T'HHmmss"
    } else {
      format.dateFormat = "yyyyMMdd'T'HHmmss'Z'"
      format.timeZone = TimeZone(identifier: "UTC")
    }
    at = format.string(from: event.occurrenceDate ?? event.startDate) + "/"
  }
  let id = event.calendarItemIdentifier.addingPercentEncoding(withAllowedCharacters: .alphanumerics.union(["-"])) ?? ""
  return "ical://ekevent/\(at)\(id)?method=show&options=more"
}

func entry(_ event: EKEvent) -> EventEntry {
  let time = ISO8601DateFormatter()
  time.timeZone = .current
  let text: (String?) -> String? = { said in
    let said = said?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    return said.isEmpty ? nil : said
  }
  var out = EventEntry(
    title: event.title ?? "",
    calendar: event.calendar.calendarIdentifier,
    start: time.string(from: event.startDate),
    end: time.string(from: event.endDate),
    allDay: event.isAllDay,
    link: link(to: event)
  )
  out.location = text(event.location)
  out.notes = text(event.notes)
  out.organizer = text(event.organizer?.name)
  let people = event.attendees ?? []
  out.attendees = people.isEmpty ? nil : people.compactMap { text($0.name) }
  switch people.first(where: { $0.isCurrentUser })?.participantStatus {
  case .accepted: out.answer = "accepted"
  case .declined: out.answer = "declined"
  case .tentative: out.answer = "tentative"
  case .pending: out.answer = "pending"
  default: break
  }
  out.canceled = event.status == .canceled ? true : nil
  out.repeats = event.hasRecurrenceRules ? true : nil
  return out
}

/// The events of the calendars named, from the start of one day to the end of another.
func events(_ question: Question) throws -> [EventEntry] {
  let store = EKEventStore()
  let wanted = Set(question.calendars ?? [])
  let calendars = store.calendars(for: .event).filter { wanted.contains($0.calendarIdentifier) }
  // EventKit takes no calendars for all of them.
  if calendars.isEmpty { return [] }
  let from = try day(question.from)
  guard let to = gregorian.date(byAdding: .day, value: 1, to: try day(question.to)), from < to else {
    throw Failure(why: "the last day is before the first")
  }
  let found = store.events(matching: store.predicateForEvents(withStart: from, end: to, calendars: calendars))
  return found.sorted { $0.compareStartDate(with: $1) == .orderedAscending }.map(entry)
}

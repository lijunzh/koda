// Koda's reader: the one program that opens what the Mac's own apps keep, and
// only to read it. macOS gives a permission to a program, by its signature. So
// that permission is the reader's, not Koda's: the server doesn't have it, nor
// has any command a thread runs, which macOS counts as the server's.
//
// Koda's server starts it for one question and reads one answer, a JSON object
// each way:
//
//   to it:   {"do":"calendars"}
//            {"do":"askForCalendars"}
//            {"do":"events","calendars":["<id>"],"from":"2026-01-05","to":"2026-01-11"}
//   from it: {"access":"granted","calendars":[…]}
//            {"access":"granted","events":[…]}
//            {"error":"…"}
//
// `access` is `granted`, `notAsked` or `refused`. Only `askForCalendars` has
// macOS ask the user; the others say how things stand.
import Darwin
import EventKit
import Foundation

struct Question: Decodable {
  let `do`: String
  var calendars: [String]?
  var from: String?
  var to: String?
}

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

struct Answer: Encodable {
  var access: String?
  var calendars: [CalendarEntry]?
  var events: [EventEntry]?
  var error: String?
}

struct Failure: Error {
  let why: String
}

/// Run this program again in its own place, as itself. macOS asks and
/// remembers for the program that is responsible for a process, which for a
/// child is the one that started it: Koda's server, or the terminal that one
/// came from. The call is private, as is every way to say this; Chromium and
/// LLDB start their children with it. Without it the question names the wrong
/// program, so there is no going on.
func becomeResponsible() throws {
  let mark = "KODA_READER_RESPONSIBLE"
  if getenv(mark) != nil { return }
  typealias SetDisclaim = @convention(c) (UnsafeMutablePointer<posix_spawnattr_t?>, Int32) -> Int32
  guard let found = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "responsibility_spawnattrs_setdisclaim") else {
    throw Failure(why: "this macOS has no way to start the reader as itself")
  }
  var attributes: posix_spawnattr_t?
  posix_spawnattr_init(&attributes)
  posix_spawnattr_setflags(&attributes, Int16(POSIX_SPAWN_SETEXEC))
  _ = unsafeBitCast(found, to: SetDisclaim.self)(&attributes, 1)
  setenv(mark, "1", 1)
  let path = Bundle.main.executablePath ?? CommandLine.arguments[0]
  var arguments: [UnsafeMutablePointer<CChar>?] = [strdup(path), nil]
  let failed = posix_spawn(nil, path, nil, &attributes, &arguments, environ)
  throw Failure(why: "the reader didn't start as itself: \(String(cString: strerror(failed)))")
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

func askForCalendars(_ store: EKEventStore) {
  let answered = DispatchSemaphore(value: 0)
  let done: (Bool, Error?) -> Void = { _, _ in answered.signal() }
  if #available(macOS 14.0, *) {
    store.requestFullAccessToEvents(completion: done)
  } else {
    store.requestAccess(to: .event, completion: done)
  }
  answered.wait()
}

func calendars(_ store: EKEventStore) -> [CalendarEntry] {
  store.calendars(for: .event).map {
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
func events(_ store: EKEventStore, _ question: Question) throws -> [EventEntry] {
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

/// Not for a command in Koda's sandbox, which may start any program: started from
/// there, the reader would still have its own permission.
func refuseInSandbox() throws {
  typealias Check = @convention(c) (pid_t, UnsafePointer<CChar>?, Int32) -> Int32
  let found = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "sandbox_check")
  guard let found, unsafeBitCast(found, to: Check.self)(getpid(), nil, 0) == 0 else {
    throw Failure(why: "the reader doesn't run in a sandbox")
  }
}

func answer(_ question: Question) throws -> Answer {
  let store = EKEventStore()
  switch question.do {
  case "askForCalendars":
    if calendarAccess() == "notAsked" { askForCalendars(store) }
    // Asked by a store from before the yes, it still says that there is nothing.
    return try answer(Question(do: "calendars"))
  case "calendars":
    let access = calendarAccess()
    return Answer(access: access, calendars: access == "granted" ? calendars(store) : nil)
  case "events":
    let access = calendarAccess()
    return Answer(access: access, events: access == "granted" ? try events(store, question) : nil)
  default:
    throw Failure(why: "the reader can't do \(question.do)")
  }
}

var said: Answer
do {
  try refuseInSandbox()
  try becomeResponsible()
  let asked = FileHandle.standardInput.readDataToEndOfFile()
  said = try answer(try JSONDecoder().decode(Question.self, from: asked))
} catch let failure as Failure {
  said = Answer(error: failure.why)
} catch {
  said = Answer(error: "the reader didn't understand the question")
}
let encoder = JSONEncoder()
encoder.outputFormatting = [.withoutEscapingSlashes, .sortedKeys]
FileHandle.standardOutput.write(try encoder.encode(said))

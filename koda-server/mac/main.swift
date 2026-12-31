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
//            {"do":"mailAccounts"}
//            {"do":"mail","accounts":["<id>"],"from":"2026-01-05","to":"2026-01-11"}
//            {"do":"mailTexts","accounts":["<id>"],"ids":[1]}
//            {"do":"messagesAccess"}
//            {"do":"messages","from":"2026-01-05","to":"2026-01-11"}
//   from it: {"access":"granted","calendars":[…]}
//            {"access":"granted","events":[…]}
//            {"error":"…"}
//
// `access` is `granted`, `notAsked` or `refused`. Only `askForCalendars` has
// macOS ask the user; the others say how things stand.
import Darwin
import Foundation

struct Question: Decodable {
  let `do`: String
  var calendars: [String]?
  var from: String?
  var to: String?
  var accounts: [String]?
  var ids: [Int]?
  /// For mail: only emails with all these words, and only those not answered.
  var search: String?
  var unanswered: Bool?
  /// For mail: only what wasn't opened yet.
  var unread: Bool?
  /// For mail: only what is in an inbox.
  var inbox: Bool?
}

struct Answer: Encodable {
  var access: String?
  var calendars: [CalendarEntry]?
  var events: [EventEntry]?
  var accounts: [AccountEntry]?
  var mail: [MailEntry]?
  /// How many there are, also where `mail` has only the newest.
  var total: Int?
  var texts: [MailText]?
  var conversations: [ConversationEntry]?
  /// Whether Contacts, which has the names for `conversations`, couldn't be read.
  var nameless: Bool?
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

/// Not for a command in Koda's sandbox, which may start any program and read any
/// file: started from there, the reader would still have its own permissions.
func refuseInSandbox() throws {
  typealias Check = @convention(c) (pid_t, UnsafePointer<CChar>?, Int32) -> Int32
  let found = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "sandbox_check")
  guard let found, unsafeBitCast(found, to: Check.self)(getpid(), nil, 0) == 0 else {
    throw Failure(why: "the reader doesn't run in a sandbox")
  }
}

func answer(_ question: Question) throws -> Answer {
  switch question.do {
  case "askForCalendars":
    if calendarAccess() == "notAsked" { askForCalendars() }
    // Anew: what asked still says that there is nothing.
    return try answer(Question(do: "calendars"))
  case "calendars":
    let access = calendarAccess()
    return Answer(access: access, calendars: access == "granted" ? calendars() : nil)
  case "events":
    let access = calendarAccess()
    return Answer(access: access, events: access == "granted" ? try events(question) : nil)
  case "mailAccounts":
    let access = try mailAccess()
    return Answer(access: access, accounts: access == "granted" ? try mailAccounts() : nil)
  case "mail":
    let access = try mailAccess()
    if access != "granted" { return Answer(access: access) }
    let found = try mail(question)
    return Answer(access: access, mail: Array(found.prefix(mostEmails)), total: found.count)
  case "mailTexts":
    let access = try mailAccess()
    return Answer(access: access, texts: access == "granted" ? try mailTexts(question) : nil)
  case "messagesAccess":
    return Answer(access: try messagesAccess())
  case "messages":
    let access = try messagesAccess()
    if access != "granted" { return Answer(access: access) }
    let people = Contacts()
    return Answer(access: access, conversations: try messages(question, people), nameless: people.unread)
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

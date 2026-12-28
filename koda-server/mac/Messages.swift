// What Messages keeps: every conversation in one database, and the names for its
// numbers and addresses in Contacts'. Both need Full Disk Access.
import Foundation

struct ConversationEntry: Encodable {
  /// Who it is with: the group's name, or the people's.
  let with: String
  let people: [String]
  /// Their numbers and addresses, as Messages has them.
  let addresses: [String]
  let group: Bool
  /// Whether the last word is the user's.
  let answered: Bool
  /// Whether macOS keeps it apart, as from someone the user doesn't know.
  let unknownSender: Bool
  let link: String
  let messages: [MessageEntry]
}

struct MessageEntry: Encodable {
  /// Who wrote it; nothing for the user.
  var from: String?
  /// `2026-01-05T08:00:00-06:00`
  let date: String
  let text: String
  let attached: Int
}

/// The most characters of a message that are given.
let mostOfText = 2000
let messagesFile = "Library/Messages/chat.db"
/// Messages counts from the start of 2001, in billionths of a second.
let start2001 = 978_307_200

func messagesAccess() throws -> String { try fileAccess(messagesFile, of: "Messages") }

/// Someone in Contacts.
struct Person {
  /// One person's on every card: iCloud can have the number and Google the address.
  let id: String
  let name: String
}

/// Whose a number or address is that both have, as two people do at home: either's. In
/// whatever order the cards come, or two such numbers would be two conversations.
func either(_ one: Person?, _ other: Person?) -> Person? {
  guard let one, let other else { return one ?? other }
  let (ids, names) = (one.id.components(separatedBy: " or "), one.name.components(separatedBy: " or "))
  let more = zip(other.id.components(separatedBy: " or "), other.name.components(separatedBy: " or "))
    .filter { !ids.contains($0) && !names.contains($1) }
  if more.isEmpty { return one }
  return Person(
    id: (ids + more.map(\.0)).sorted().joined(separator: " or "),
    name: (names + more.map(\.1)).sorted().joined(separator: " or "))
}

/// The people in Contacts, by each of their addresses and numbers (`keys`).
func contacts() -> [String: Person] {
  let folder = "Library/Application Support/AddressBook"
  let file = "AddressBook-v22.abcddb"
  let sources = (try? FileManager.default.contentsOfDirectory(atPath: "\(home)/\(folder)/Sources")) ?? []
  var people: [String: Person] = [:]
  for path in ["\(folder)/\(file)"] + sources.map({ "\(folder)/Sources/\($0)/\(file)" }) {
    // Without a name the number itself is shown.
    guard FileManager.default.fileExists(atPath: "\(home)/\(path)"), let book = try? Database(path) else { continue }
    for (table, column) in [("ZABCDPHONENUMBER", "ZFULLNUMBER"), ("ZABCDEMAILADDRESS", "ZADDRESS")] {
      let rows = try? book.rows(
        """
        SELECT a.\(column), r.ZFIRSTNAME, r.ZLASTNAME, r.ZNICKNAME, r.ZORGANIZATION, r.Z_PK
        FROM \(table) a JOIN ZABCDRECORD r ON r.Z_PK = a.ZOWNER
        """)
      for row in rows ?? [] {
        let whole = [row.text(1), row.text(2)].filter { !$0.isEmpty }.joined(separator: " ")
        guard let name = [whole, row.text(3), row.text(4)].first(where: { !$0.isEmpty }) else { continue }
        let isFull = !row.text(1).isEmpty && !row.text(2).isEmpty
        let person = Person(id: isFull ? "name \(name.lowercased())" : "\(path) \(row.int(5))", name: name)
        for key in Set(keys(ofContact: row.text(0))) {
          people[key] = either(people[key], person)
        }
      }
    }
  }
  return people
}

/// The country codes of two digits. Those of one are 1 and 7, and the rest have three.
let twoDigits: Set<String> = [
  "20", "27", "30", "31", "32", "33", "34", "36", "39", "40", "41", "43", "44", "45", "46", "47", "48", "49", "51",
  "52", "53", "54", "55", "56", "57", "58", "60", "61", "62", "63", "64", "65", "66", "81", "82", "84", "86", "90",
  "91", "92", "93", "94", "95", "98",
]

/// What a number or address in Contacts is found by: a whole number with its country as
/// `+15551234567`, the number in its country as `national 5551234567`, without the 0 that
/// many countries dial before it, and the digits as they are written.
func keys(ofContact written: String) -> [String] {
  if written.contains("@") { return [written.trimmingCharacters(in: .whitespaces).lowercased()] }
  // Without an extension, and without the 0 of "+44 (0)20 …".
  let number = (written.lowercased().components(separatedBy: CharacterSet(charactersIn: "x;,#e")).first ?? "")
    .replacingOccurrences(of: "(0)", with: "").trimmingCharacters(in: .whitespaces)
  let digits = number.filter { $0.isASCII && $0.isNumber }
  if digits.count < 3 { return [] }
  if number.contains("+") { return ["+" + digits] }
  if digits.hasPrefix("00") { return ["+" + digits.dropFirst(2)] }
  // "1 (555) 123-4567" has North America's country code; "155 5123 4567" is China's own.
  if digits.count == 11, digits.hasPrefix("1"), number.dropFirst().first?.isNumber == false {
    return ["+" + digits, "as is " + digits]
  }
  let national = digits.drop { $0 == "0" }
  return ["national " + national, "national " + digits, "+" + digits, "as is " + digits]
}

/// Who writes from `address`: a number as Messages has it, with its country, or an email
/// address.
func person(at address: String, in people: [String: Person]) -> Person? {
  if address.contains("@") { return people[address.lowercased()] }
  let digits = address.filter { $0.isASCII && $0.isNumber }
  guard address.hasPrefix("+") else { return digits.isEmpty ? nil : people["as is " + digits] }
  let code = digits.hasPrefix("1") || digits.hasPrefix("7") ? 1 : twoDigits.contains(String(digits.prefix(2))) ? 2 : 3
  let own = String(digits.dropFirst(code))
  // One card can have it with its country and another without.
  return either(people["+" + digits], own.count < 6 ? nil : people["national " + own])
}

/// A link that opens the conversation with `address`, and says nothing in it.
func link(toConversationWith address: String) -> String {
  let known = address.range(of: #"^(\+?[0-9]{3,15}|[A-Za-z0-9._+-]+@[A-Za-z0-9.-]+)$"#, options: .regularExpression)
  return known == nil ? "" : "imessage://\(address)"
}

/// The conversations with a message from the start of one day to the end of another,
/// the latest first, each with its messages of those days in their order. What someone
/// writes from a number and from an address, or by iMessage and by SMS, is one.
func messages(_ question: Question) throws -> [ConversationEntry] {
  let from = try day(question.from)
  guard let to = gregorian.date(byAdding: .day, value: 1, to: try day(question.to)), from < to else {
    throw Failure(why: "the last day is before the first")
  }
  let store = try Database(messagesFile)
  let people = contacts()
  let stamp = { (date: Date) in (Int(date.timeIntervalSince1970) - start2001) * 1_000_000_000 }
  // Without reactions, notes such as "Dana left", what was taken back, junk, and what
  // the user wrote that wasn't sent, or not yet.
  // What was taken back is kept as edited, with nothing left in it.
  let real = """
    m.associated_message_type = 0 AND m.item_type = 0 AND m.is_spam = 0 AND COALESCE(m.date_retracted, 0) = 0
    AND NOT (COALESCE(m.date_edited, 0) != 0 AND m.attributedBody IS NULL AND COALESCE(m.text, '') = '')
    AND NOT (m.is_from_me = 1 AND COALESCE(m.error, 0) != 0) AND m.date <= \(stamp(Date()) + 60_000_000_000)
    """
  let rows = try store.rows(
    """
    SELECT j.chat_id, m.is_from_me, h.id, m.date, m.text, m.attributedBody,
           (SELECT COUNT(*) FROM message_attachment_join f WHERE f.message_id = m.ROWID)
    FROM message m JOIN chat_message_join j ON j.message_id = m.ROWID
    LEFT JOIN handle h ON h.ROWID = m.handle_id
    WHERE m.date >= ? AND m.date < ? AND \(real)
    ORDER BY m.date, m.ROWID
    """, [stamp(from), stamp(to)])
  let named = { (address: String) in person(at: address, in: people)?.name ?? address }

  let chats = try store.rows("SELECT ROWID, display_name, chat_identifier, style, COALESCE(is_filtered, 0) FROM chat")
  let members = Dictionary(
    grouping: try store.rows("SELECT j.chat_id, h.id FROM chat_handle_join j JOIN handle h ON h.ROWID = j.handle_id"),
    by: { $0.int(0) }
  ).mapValues { $0.map { $0.text(1) } }
  // 43 is a group, and 45 a conversation with one.
  let isGroup = { (chat: Row) in chat.int(3) == 43 }
  let together = Dictionary(grouping: chats) { chat -> String in
    if isGroup(chat) {
      // The same people under the same name are one group, however many rows it has.
      let who = (members[chat.int(0)] ?? []).map { person(at: $0, in: people)?.id ?? $0.lowercased() }
      return who.isEmpty ? "group \(chat.int(0))" : "group \(chat.text(1)) \(Set(who).sorted())"
    }
    let address = members[chat.int(0)]?.first ?? chat.text(2)
    return person(at: address, in: people)?.id ?? address.lowercased()
  }
  let place = Dictionary(uniqueKeysWithValues: together.flatMap { key, chats in chats.map { ($0.int(0), key) } })

  let time = ISO8601DateFormatter()
  time.timeZone = .current
  var said: [String: [MessageEntry]] = [:]
  var latest: [String: Int] = [:]
  for row in rows {
    guard let key = place[row.int(0)] else { continue }
    let words = (row.text(4).isEmpty ? row.data(5).flatMap(plainText) ?? "" : row.text(4))
      // Stands for each attached file.
      .replacingOccurrences(of: "\u{fffc}", with: "")
      .trimmingCharacters(in: .whitespacesAndNewlines)
    let date = Date(timeIntervalSince1970: TimeInterval(row.int(3) / 1_000_000_000 + start2001))
    // One with no words and no file, such as a payment, is told as one that can't be read.
    said[key, default: []].append(MessageEntry(
      from: row.int(1) != 0 ? nil : named(row.text(2)), date: time.string(from: date), text: String(words.prefix(mostOfText)),
      attached: row.int(6)))
    latest[key] = row.int(3)
  }
  let found = try said.compactMap { key, messages -> (Int, ConversationEntry)? in
    guard let chats = together[key], let first = chats.first, let at = latest[key] else { return nil }
    let group = isGroup(first)
    var addresses: [String] = []
    for address in chats.flatMap({ chat in members[chat.int(0)] ?? (group ? [] : [chat.text(2)]) })
    where !addresses.contains(address) { addresses.append(address) }
    var names: [String] = []
    for name in addresses.map(named) where !names.contains(name) { names.append(name) }
    let with = [first.text(1), names.joined(separator: ", "), named(first.text(2))].first { !$0.isEmpty } ?? ""
    // Of the whole conversation, not only of these days.
    let ids = chats.map { $0.int(0) }
    let last = try store.rows(
      """
      SELECT m.is_from_me FROM message m JOIN chat_message_join j ON j.message_id = m.ROWID
      WHERE j.chat_id IN (\(marks(ids))) AND \(real) ORDER BY m.date DESC, m.ROWID DESC LIMIT 1
      """, ids)
    return (at, ConversationEntry(
      with: with, people: names, addresses: addresses, group: group, answered: last.first?.int(0) == 1,
      unknownSender: chats.allSatisfy { $0.int(4) != 0 },
      // Messages has no link to a group.
      link: group ? "" : link(toConversationWith: addresses.first ?? ""), messages: messages))
  }
  return found.sorted { $0.0 > $1.0 }.map(\.1)
}

/// The words of a message that is kept as styled text (`NSAttributedString` in Apple's
/// old archive). Its string is found by hand: unpacking such an archive makes whatever
/// objects it names, and others write these.
func plainText(_ body: Data) -> String? {
  let bytes = [UInt8](body)
  guard let mark = body.range(of: Data("NSString".utf8)) else { return nil }
  // Five bytes on: the class's end, and `+` for a string of bytes. Then its length.
  guard let plus = bytes[mark.upperBound...].prefix(8).firstIndex(of: 0x2B), plus + 1 < bytes.count else { return nil }
  var at = plus + 1
  var length = Int(bytes[at])
  let wide = [0x81: 2, 0x82: 4][length] ?? 0
  at += 1
  if wide > 0 {
    guard at + wide <= bytes.count else { return nil }
    length = (0..<wide).reduce(0) { $0 | Int(bytes[at + $1]) << (8 * $1) }
    at += wide
  }
  guard length <= bytes.count - at else { return nil }
  return String(decoding: bytes[at..<(at + length)], as: UTF8.self)
}

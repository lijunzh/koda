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
  /// What the user reacted with since the last word, if it isn't theirs: "a thumbs up".
  let reaction: String?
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
  /// Whether it came to the user and they haven't opened it yet.
  let unread: Bool
  let reactions: [ReactionEntry]
}

/// What somebody reacted to a message with.
struct ReactionEntry: Encodable {
  /// Who; nothing for the user.
  let from: String?
  /// "a thumbs up", or the emoji.
  let with: String
}

/// A reaction by its number in Messages; nothing for one that was taken back.
func reaction(_ kind: Int, _ emoji: String) -> String? {
  let known = ["a heart", "a thumbs up", "a thumbs down", "a laugh", "exclamation marks", "a question mark"]
  if kind >= 3000 { return nil }
  return kind - 2000 < known.count ? known[kind - 2000] : emoji.isEmpty ? "an emoji" : emoji
}

/// The reactions there are to each message, by its id: of each person the last to it, or to
/// one part of it, unless it was taken back.
func reactions(_ rows: [Row], _ people: Contacts) -> [String: [ReactionEntry]] {
  var found: [String: [(key: String, entry: ReactionEntry)]] = [:]
  for row in rows {
    // `p:0/<id>`, `bp:<id>`, or the id alone.
    let part = row.text(0)
    let id = String(part.split(whereSeparator: { "/:".contains($0) }).last ?? "")
    let address = row.int(1) != 0 ? nil : row.text(2)
    let person = address.flatMap(people.person(at:))
    // Not by the name, which another can have too.
    let key = "\(part) \(address.map { "from \(person?.id ?? $0.lowercased())" } ?? "")"
    found[id]?.removeAll { $0.key == key }
    if let with = reaction(row.int(3), row.text(4)) {
      found[id, default: []].append((key, ReactionEntry(from: address.map { person?.name ?? $0 }, with: with)))
    }
  }
  return found.mapValues { $0.map(\.entry) }
}

/// The most characters of a message that are given.
let mostOfText = 2000
let messagesFile = "Library/Messages/chat.db"
/// Messages counts from the start of 2001, in billionths of a second.
let start2001 = 978_307_200

func messagesAccess() throws -> String { try fileAccess(messagesFile, of: "Messages") }

/// What a card for more than one person has between their names, in small letters: the "E" of
/// "John E Smith" is another.
let joining: Set<Substring> = ["&", "+", "/", "and", "or", "und", "oder", "et", "ou", "och", "en", "y", "o", "e", "和", "与", "と"]

/// Someone in Contacts.
struct Person {
  /// One person's on every card: iCloud can have the number and Google the address.
  let id: String
  let name: String

  /// Whether the name is the other's, or a part of it in whole words: "Dana" is, of "Dana Doe".
  /// It isn't of "Dana & Sam", a card of two.
  func mayBe(_ other: Person) -> Bool {
    let (own, more) = (name.split(separator: " "), other.name.split(separator: " "))
    return Set(own.map { $0.lowercased() }).isSubset(of: more.map { $0.lowercased() })
      && Set(more).subtracting(own).isDisjoint(with: joining)
  }
}

/// Whose the numbers and addresses are, by Contacts.
struct Contacts {
  /// The people by each of their numbers and addresses (`keys`).
  private var found: [String: [Person]] = [:]
  /// Who somebody is that another card has more of.
  private var same: [String: Person] = [:]
  /// Whether some of it couldn't be read, so that numbers stay without their names.
  private(set) var unread = false

  init() {
    let folder = "Library/Application Support/AddressBook"
    let file = "AddressBook-v22.abcddb"
    let sources = (try? FileManager.default.contentsOfDirectory(atPath: "\(home)/\(folder)/Sources")) ?? []
    for path in ["\(folder)/\(file)"] + sources.sorted().map({ "\(folder)/Sources/\($0)/\(file)" })
    where FileManager.default.fileExists(atPath: "\(home)/\(path)") {
      do { try read(path) } catch { unread = true }
    }
    // Cards that share a number or an address, one with the name of the other or a part of
    // it, are one person's. In an order of its own, or the answer could change by the day.
    for key in found.keys.sorted() {
      for one in found[key] ?? [] {
        for other in found[key] ?? [] {
          let (one, other) = (whole(one), whole(other))
          if one.id != other.id, one.mayBe(other), !other.mayBe(one) || one.id > other.id { same[one.id] = other }
        }
      }
    }
  }

  private mutating func read(_ path: String) throws {
    let book = try Database(path)
    for (table, column) in [("ZABCDPHONENUMBER", "ZFULLNUMBER"), ("ZABCDEMAILADDRESS", "ZADDRESS")] {
      let rows = try book.rows(
        """
        SELECT a.\(column), r.ZFIRSTNAME, r.ZLASTNAME, r.ZNICKNAME, r.ZORGANIZATION, r.Z_PK
        FROM \(table) a JOIN ZABCDRECORD r ON r.Z_PK = a.ZOWNER
        """)
      for row in rows {
        let whole = [row.text(1), row.text(2)].filter { !$0.isEmpty }.joined(separator: " ")
        guard let name = [whole, row.text(3), row.text(4)].first(where: { !$0.isEmpty }) else { continue }
        let isFull = !row.text(1).isEmpty && !row.text(2).isEmpty
        let person = Person(id: isFull ? "name \(name.lowercased())" : "\(path) \(row.int(5))", name: name)
        for key in Set(keys(ofContact: row.text(0))) { found[key, default: []].append(person) }
      }
    }
  }

  private func whole(_ person: Person) -> Person {
    var person = person
    while let more = same[person.id] { person = more }
    return person
  }

  /// Who writes from `address`: a number as Messages has it, with its country, or an email
  /// address. One that two people have, as at home, is either's.
  func person(at address: String) -> Person? {
    var keys = [address.lowercased()]
    if !address.contains("@") {
      let digits = address.filter { $0.isASCII && $0.isNumber }
      if digits.isEmpty { return nil }
      keys = ["as is " + digits]
      if address.hasPrefix("+") {
        // One card can have it with its country and another without.
        let own = ownPart(digits)
        keys = ["+" + digits] + (own.count < 6 ? [] : ["national " + own])
      }
    }
    let people = keys.flatMap { found[$0] ?? [] }.map(whole)
    let each = Dictionary(people.map { ($0.id, $0.name) }, uniquingKeysWith: { one, _ in one })
    if each.isEmpty { return nil }
    return Person(
      id: each.keys.sorted().joined(separator: " or "), name: Set(each.values).sorted().joined(separator: " or "))
  }
}

/// The country codes of two digits. Those of one are 1 and 7, and the rest have three.
let twoDigits: Set<String> = [
  "20", "27", "30", "31", "32", "33", "34", "36", "39", "40", "41", "43", "44", "45", "46", "47", "48", "49", "51",
  "52", "53", "54", "55", "56", "57", "58", "60", "61", "62", "63", "64", "65", "66", "81", "82", "84", "86", "90",
  "91", "92", "93", "94", "95", "98",
]

/// The number in its country, of one with its country's code.
func ownPart(_ digits: String) -> String {
  let code = digits.hasPrefix("1") || digits.hasPrefix("7") ? 1 : twoDigits.contains(String(digits.prefix(2))) ? 2 : 3
  return String(digits.dropFirst(code))
}

/// What a number or address in Contacts is found by: a whole number with its country as
/// `+15551234567`, the number in its country as `national 5551234567`, without the 0 that
/// many countries dial before it, and the digits as they are written. `own` is only for
/// finding two cards of one person, as a number elsewhere can have the same digits.
func keys(ofContact written: String) -> [String] {
  if written.contains("@") { return [written.trimmingCharacters(in: .whitespaces).lowercased()] }
  // Without an extension, and without the 0 of "+44 (0)20 …".
  let number = (written.lowercased().components(separatedBy: CharacterSet(charactersIn: "x;,#e")).first ?? "")
    .replacingOccurrences(of: "(0)", with: "").trimmingCharacters(in: .whitespaces)
  let digits = number.filter { $0.isASCII && $0.isNumber }
  if digits.count < 3 { return [] }
  if number.contains("+") { return ["+" + digits, "own " + ownPart(digits)] }
  if digits.hasPrefix("00") { return ["+" + digits.dropFirst(2), "own " + ownPart(String(digits.dropFirst(2)))] }
  // "1 (555) 123-4567" has North America's country code; "155 5123 4567" is China's own.
  if digits.count == 11, digits.hasPrefix("1"), number.dropFirst().first?.isNumber == false {
    return ["+" + digits, "as is " + digits, "own " + ownPart(digits)]
  }
  let national = digits.drop { $0 == "0" }
  // "15551234567" can be with its country or not.
  let whole = digits.count == 11 && digits.hasPrefix("1") ? ["own " + digits.dropFirst()] : []
  return ["national " + national, "national " + digits, "+" + digits, "as is " + digits, "own " + national] + whole
}

/// A link that opens the conversation with `address`, and says nothing in it.
func link(toConversationWith address: String) -> String {
  let known = address.range(of: #"^(\+?[0-9]{3,15}|[A-Za-z0-9._+-]+@[A-Za-z0-9.-]+)$"#, options: .regularExpression)
  return known == nil ? "" : "imessage://\(address)"
}

/// The conversations with a message from the start of one day to the end of another,
/// the latest first, each with its messages of those days in their order. What someone
/// writes from a number and from an address, or by iMessage and by SMS, is one.
func messages(_ question: Question, _ people: Contacts) throws -> [ConversationEntry] {
  let from = try day(question.from)
  guard let to = gregorian.date(byAdding: .day, value: 1, to: try day(question.to)), from < to else {
    throw Failure(why: "the last day is before the first")
  }
  let store = try Database(messagesFile)
  let stamp = { (date: Date) in (Int(date.timeIntervalSince1970) - start2001) * 1_000_000_000 }
  // Without reactions, which are told with their message, notes such as "Dana left", what was taken back, junk, and what
  // the user wrote that wasn't sent, or not yet.
  // What was taken back is kept as edited, with nothing left in it.
  let there = "NOT (m.is_from_me = 1 AND COALESCE(m.error, 0) != 0) AND m.date <= \(stamp(Date()) + 60_000_000_000)"
  let real = """
    m.associated_message_type = 0 AND m.item_type = 0 AND m.is_spam = 0 AND COALESCE(m.date_retracted, 0) = 0
    AND NOT (COALESCE(m.date_edited, 0) != 0 AND m.attributedBody IS NULL AND COALESCE(m.text, '') = '')
    AND \(there)
    """
  let rows = try store.rows(
    """
    SELECT j.chat_id, m.is_from_me, h.id, m.date, m.text, m.attributedBody,
           (SELECT COUNT(*) FROM message_attachment_join f WHERE f.message_id = m.ROWID), m.is_read, m.guid
    FROM message m JOIN chat_message_join j ON j.message_id = m.ROWID
    LEFT JOIN handle h ON h.ROWID = m.handle_id
    WHERE m.date >= ? AND m.date < ? AND \(real)
    ORDER BY m.date, m.ROWID
    """, [stamp(from), stamp(to)])
  let named = { (address: String) in people.person(at: address)?.name ?? address }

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
      let who = (members[chat.int(0)] ?? []).map { people.person(at: $0)?.id ?? $0.lowercased() }
      return who.isEmpty ? "group \(chat.int(0))" : "group \(chat.text(1)) \(Set(who).sorted())"
    }
    let address = members[chat.int(0)]?.first ?? chat.text(2)
    return people.person(at: address)?.id ?? address.lowercased()
  }
  let place = Dictionary(uniqueKeysWithValues: together.flatMap { key, chats in chats.map { ($0.int(0), key) } })

  // Since macOS 15.
  let has = try store.rows("SELECT 1 FROM pragma_table_info('message') WHERE name = 'associated_message_emoji'")
  let emoji = has.isEmpty ? "NULL" : "m.associated_message_emoji"
  // One comes after its message, so those from before these days are to others.
  let reacted = reactions(
    try store.rows(
      """
      SELECT m.associated_message_guid, m.is_from_me, h.id, m.associated_message_type, \(emoji)
      FROM message m LEFT JOIN handle h ON h.ROWID = m.handle_id
      WHERE m.date >= ? AND m.associated_message_type BETWEEN 2000 AND 3999 AND \(there) ORDER BY m.date, m.ROWID
      """, [stamp(from)]), people)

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
      attached: row.int(6), unread: row.int(1) == 0 && row.int(7) == 0,
      reactions: reacted[row.text(8)] ?? []))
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
      SELECT m.is_from_me, m.date FROM message m JOIN chat_message_join j ON j.message_id = m.ROWID
      WHERE j.chat_id IN (\(marks(ids))) AND \(real) ORDER BY m.date DESC, m.ROWID DESC LIMIT 1
      """, ids).first
    // The user's own since then: 2001 is a thumbs up, and 3001 takes it back.
    let reactions = try store.rows(
      """
      SELECT m.associated_message_type, \(emoji) FROM message m JOIN chat_message_join j ON j.message_id = m.ROWID
      WHERE j.chat_id IN (\(marks(ids))) AND m.is_from_me = 1 AND m.date > \(last?.int(1) ?? 0) AND \(there)
      AND m.associated_message_type BETWEEN 2000 AND 3999 ORDER BY m.date DESC, m.ROWID DESC LIMIT 1
      """, ids)
    return (at, ConversationEntry(
      with: with, people: names, addresses: addresses, group: group, answered: last?.int(0) == 1,
      reaction: last?.int(0) == 1 ? nil : reactions.first.flatMap { reaction($0.int(0), $0.text(1)) },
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

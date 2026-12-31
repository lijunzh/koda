// What Mail keeps: its index of the messages, and each message in a file of its
// own. Both need Full Disk Access.
import Foundation

struct AccountEntry: Encodable {
  let id: String
  let name: String
  let address: String
}

struct MailEntry: Encodable {
  let id: Int
  let account: String
  let from: String
  let address: String
  let subject: String
  /// `2026-01-05T08:00:00-06:00`
  let date: String
  let read: Bool
  /// Whether the user answered it, or wrote later in the same conversation.
  let answered: Bool
  /// Whether it is in the inbox still, and not put away or kept out of it by a rule.
  let inbox: Bool
  let summary: String
  let link: String
}

struct MailText: Encodable {
  let id: Int
  let account: String
  /// The message as it came, in base64.
  let source: String
  /// Whether it is longer than what is given.
  let cut: Bool
}

/// Mailboxes that nobody means by their mail, by the names that servers and Mail give
/// them, in the languages they are common in.
let left: Set<String> = drafts.union([
  "trash", "deleted", "deleted messages", "deleted items", "bin", "junk", "junk e-mail", "junk email", "spam", "bulk",
  "bulk mail",
  "papierkorb", "gelöschte elemente", "gelöschte objekte", "junk-e-mail", "werbung", "corbeille",
  "éléments supprimés", "courrier indésirable", "indésirables", "papelera", "elementos eliminados",
  "correo no deseado", "cestino", "posta eliminata", "posta indesiderata", "lixeira",
  "已删除", "已删除邮件", "已刪除的郵件", "垃圾邮件", "垃圾郵件", "垃圾桶", "ゴミ箱", "迷惑メール",
  "휴지통", "스팸함",
])
let drafts: Set<String> = [
  "draft", "drafts", "outbox", "entwürfe", "brouillons", "borradores", "bozze", "rascunhos", "草稿", "草稿箱", "下書き",
  "임시보관함",
]
let sentNames: Set<String> = [
  "sent", "sent messages", "sent items", "sent mail", "gesendet", "gesendete elemente", "gesendete objekte", "envoyés",
  "messages envoyés", "éléments envoyés", "enviados", "elementos enviados", "inviati", "posta inviata", "已发送",
  "已发送邮件", "寄件備份", "送信済み", "送信済みメール", "보낸편지함",
]
let inboxNames: Set<String> = [
  "inbox", "posteingang", "boîte de réception", "bandeja de entrada", "posta in arrivo", "caixa de entrada",
  "postvak in", "收件箱", "收件匣", "受信トレイ", "받은 편지함",
]
/// The most emails that are given, and the most characters of a line of one.
let mostEmails = 1000
let mostOfLine = 400
/// The most of a message that is given: its text comes before what is attached.
let mostOfMessage = 2 * 1024 * 1024

struct Mailbox {
  let row: Int
  let account: String
  /// `INBOX`, or `Archive/2026` for one in another.
  let path: String

  /// From `imap://<account>/<path>`.
  init?(_ row: Row) {
    self.row = row.int(0)
    let parts = row.text(1).components(separatedBy: "://")
    guard parts.count == 2, let slash = parts[1].firstIndex(of: "/") else { return nil }
    let host = parts[1][..<slash]
    account = String(host.split(separator: "@").last ?? host)
    path = String(parts[1][parts[1].index(after: slash)...]).removingPercentEncoding ?? ""
  }

  /// `Trash/Old` is trash, too.
  private var names: [String] {
    path.precomposedStringWithCanonicalMapping.lowercased().split(separator: "/").map(String.init)
  }
  var isLeftOut: Bool { names.contains(where: left.contains) }
  var isDrafts: Bool { names.contains(where: drafts.contains) }
  var isInbox: Bool { inboxNames.contains(path.precomposedStringWithCanonicalMapping.lowercased()) }
  /// Gmail's and Proton's, for one.
  var isAll: Bool { names.last == "all mail" }
  var isSent: Bool { names.contains(where: sentNames.contains) }
}

/// Mail's folder of this macOS, such as `Library/Mail/V10`: the newest.
func mailFolder() throws -> String {
  let mail = "Library/Mail"
  let found = (try? FileManager.default.contentsOfDirectory(atPath: "\(home)/\(mail)")) ?? []
  let versions = found.filter { $0.hasPrefix("V") }.compactMap { Int($0.dropFirst()) }
  guard let newest = versions.max() else { throw Failure(why: "Mail has no messages on this Mac") }
  return "\(mail)/V\(newest)"
}

func mailAccess() throws -> String { try fileAccess("Library/Mail", of: "Mail") }

func openMail() throws -> (Database, [Mailbox]) {
  let index = try Database("\(mailFolder())/MailData/Envelope Index")
  return (index, try index.rows("SELECT ROWID, url FROM mailboxes").compactMap(Mailbox.init))
}

func mailAccounts() throws -> [AccountEntry] {
  let (_, mailboxes) = try openMail()
  let used = Array(Set(mailboxes.map(\.account)))
  let accounts = try Database("Library/Accounts/Accounts4.sqlite")
  // An account's mail is a part of it, which has the name.
  let rows = try accounts.rows(
    """
    SELECT a.ZIDENTIFIER, COALESCE(NULLIF(a.ZACCOUNTDESCRIPTION, ''), p.ZACCOUNTDESCRIPTION),
           COALESCE(NULLIF(a.ZUSERNAME, ''), p.ZUSERNAME)
    FROM ZACCOUNT a LEFT JOIN ZACCOUNT p ON a.ZPARENTACCOUNT = p.Z_PK
    WHERE a.ZIDENTIFIER IN (\(marks(used)))
    """, used)
  return rows.map { row in
    AccountEntry(id: row.text(0), name: [row.text(1), row.text(2)].first { !$0.isEmpty } ?? "An account", address: row.text(2))
  }
}

/// `numbers` for a list in SQL.
func list(_ numbers: [Int]) -> String { numbers.map(String.init).joined(separator: ",") }

/// The mail of the accounts named, and what of it is whose.
struct Mine {
  let index: Database
  let own: [Mailbox]
  /// SQL for the mailboxes of the message `m`: the one that has it and, as Gmail has
  /// one for all and the others as labels, those too.
  private let places: String
  /// The accounts' own addresses, as the index numbers them.
  private let addresses: [Int]

  init(_ accounts: [String]) throws {
    let mailboxes: [Mailbox]
    (index, mailboxes) = try openMail()
    own = mailboxes.filter { accounts.contains($0.account) }
    let labels = try index.rows("SELECT 1 FROM sqlite_master WHERE name = 'labels'")
    places = labels.isEmpty ? "SELECT m.mailbox" : "SELECT m.mailbox UNION ALL SELECT l.mailbox_id FROM labels l WHERE l.message_id = m.ROWID"
    let written = try mailAccounts().filter { accounts.contains($0.id) && $0.address.contains("@") }.map(\.address)
    addresses = try index.rows("SELECT ROWID FROM addresses WHERE address COLLATE NOCASE IN (\(marks(written)))", written)
      .map { $0.int(0) }
  }

  private func isIn(_ mailboxes: [Mailbox]) -> String {
    "EXISTS (SELECT 1 FROM (\(places)) p WHERE p.mailbox IN (\(list(mailboxes.map(\.row)))))"
  }

  /// SQL for whether the user wrote the message `m`.
  private var wrote: String { "(\(isIn(own.filter(\.isSent))) OR COALESCE(m.sender, 0) IN (\(list(addresses))))" }

  /// SQL for whether the message `m` is in an inbox, or may be: all mail of an account
  /// whose inbox isn't found.
  var isInInbox: String {
    let known = Set(own.filter(\.isInbox).map(\.account))
    return isIn(own.filter { $0.isInbox || !known.contains($0.account) })
  }

  /// SQL for whether the message `m` is in these accounts, and isn't trash, junk or a draft.
  private var counts: String {
    let there = "m.deleted = 0 AND m.mailbox IN (\(list(own.map(\.row)))) AND NOT \(isIn(own.filter(\.isLeftOut)))"
    // A mailbox for all of an account's mail can have its drafts and junk, too: what is
    // there and in one of those is a draft or junk. One that is elsewhere too counts there.
    // Mail can come back from the junk, which its old copy there is then marked deleted for;
    // a draft that was thrown away is none the less a draft.
    let hidden = own.filter(\.isAll).map { all -> String in
      let others = own.filter { $0.account == all.account && $0.row != all.row }
      let left = others.filter(\.isLeftOut)
      return """
         AND NOT (m.mailbox = \(all.row) AND m.message_id != 0
        AND m.global_message_id IN (
          SELECT c.global_message_id FROM messages c
          WHERE c.message_id != 0 AND (c.mailbox IN (\(list(left.filter(\.isDrafts).map(\.row))))
          OR c.deleted = 0 AND c.mailbox IN (\(list(left.map(\.row))))))
        AND NOT \(isIn(others.filter { !$0.isLeftOut })))
        """
    }
    return there + hidden.joined()
  }

  /// SQL for whether the message `m` came to the user.
  var came: String { "(\(counts) AND NOT \(wrote))" }

  /// SQL for whether the user sent the message `m`: a reply begun or thrown away answers no one.
  var sent: String { "(\(counts) AND \(wrote))" }
}

/// The mail that came in the accounts named, from the start of one day to the end
/// of another, newest first.
func mail(_ question: Question) throws -> [MailEntry] {
  let mine = try Mine(question.accounts ?? [])
  if mine.own.isEmpty { return [] }
  let from = try day(question.from)
  guard let to = gregorian.date(byAdding: .day, value: 1, to: try day(question.to)), from < to else {
    throw Failure(why: "the last day is before the first")
  }
  let rows = try mine.index.rows(
    """
    SELECT m.ROWID, m.mailbox, a.comment, a.address, m.subject_prefix, s.subject, m.date_received, m.read,
           (m.flags & 4) != 0, t.summary, g.message_id_header, m.message_id, m.global_message_id, m.conversation_id,
           \(mine.isInInbox)
    FROM messages m
    LEFT JOIN subjects s ON s.ROWID = m.subject
    LEFT JOIN addresses a ON a.ROWID = m.sender
    LEFT JOIN summaries t ON t.ROWID = m.summary
    LEFT JOIN message_global_data g ON g.ROWID = m.global_message_id
    WHERE m.date_received >= ? AND m.date_received < ? AND \(mine.came)
    ORDER BY m.date_received DESC, m.ROWID
    """, [Int(from.timeIntervalSince1970), Int(to.timeIntervalSince1970)])

  // When the user last wrote in each conversation.
  let conversations = Set(rows.map { $0.int(13) }).subtracting([0])
  let replies = try mine.index.rows(
    """
    SELECT m.conversation_id, MAX(COALESCE(m.date_sent, m.date_received)) FROM messages m
    WHERE m.conversation_id IN (\(list(Array(conversations)))) AND \(mine.sent)
    GROUP BY m.conversation_id
    """)
  let wrote = Dictionary(uniqueKeysWithValues: replies.map { ($0.int(0), $0.int(1)) })

  // One message can be in two mailboxes, and only one of the copies marked. Without an
  // id of its own a message is no other's copy.
  let copy = { (row: Row) in row.int(11) == 0 ? "row \(row.int(0))" : "message \(row.int(12))" }
  let copies = Dictionary(grouping: rows, by: copy)
  let accounts = Dictionary(uniqueKeysWithValues: mine.own.map { ($0.row, $0.account) })
  let words = (question.search ?? "").lowercased().split(whereSeparator: \.isWhitespace)
  let time = ISO8601DateFormatter()
  time.timeZone = .current
  var seen = Set<String>()
  return rows.compactMap { row in
    guard seen.insert(copy(row)).inserted, let account = accounts[row.int(1)] else { return nil }
    let all = copies[copy(row)] ?? [row]
    let answered = all.contains { $0.int(8) != 0 } || wrote[row.int(13)].map { $0 > row.int(6) } ?? false
    if question.unanswered == true && answered { return nil }
    let read = all.contains { $0.int(7) != 0 }
    if question.unread == true && read { return nil }
    let inbox = all.contains { $0.int(14) != 0 }
    if question.inbox == true && !inbox { return nil }
    let (name, address, subject) = (row.text(2), row.text(3), row.text(4) + row.text(5))
    let said = "\(name) \(address) \(subject) \(row.text(9))".lowercased()
    if !words.allSatisfy({ said.contains($0) }) { return nil }
    let header = row.text(10).trimmingCharacters(in: CharacterSet(charactersIn: "<> \n"))
    let id = header.addingPercentEncoding(withAllowedCharacters: .alphanumerics.union(CharacterSet(charactersIn: "-._~")))
    return MailEntry(
      id: row.int(0), account: account,
      from: String(name.prefix(mostOfLine)), address: String(address.prefix(mostOfLine)),
      subject: String(subject.prefix(mostOfLine)),
      date: time.string(from: Date(timeIntervalSince1970: TimeInterval(row.int(6)))),
      read: read, answered: answered, inbox: inbox, summary: String(row.text(9).prefix(mostOfLine)),
      link: header.isEmpty || header.count > 300 ? "" : "message://%3C\(id ?? "")%3E")
  }
}

/// The messages by their ids, of the mail that came to the accounts named and no other.
func mailTexts(_ question: Question) throws -> [MailText] {
  let mine = try Mine(question.accounts ?? [])
  let ids = question.ids ?? []
  if mine.own.isEmpty { return [] }
  let wanted = try mine.index.rows(
    "SELECT m.ROWID, m.mailbox, m.message_id, m.global_message_id FROM messages m WHERE m.ROWID IN (\(list(ids))) AND \(mine.came)")
  let folder = "\(home)/\(try mailFolder())"
  var found: [Int: MailText] = [:]
  for row in wanted {
    // Its copies in other mailboxes of these accounts, one of which may have the file.
    let copies = row.int(2) == 0 ? [] : try mine.index.rows(
      "SELECT m.ROWID, m.mailbox FROM messages m WHERE m.global_message_id = ? AND m.message_id != 0 AND m.ROWID != ? AND \(mine.came)",
      [row.int(3), row.int(0)])
    for copy in [row] + copies where found[row.int(0)] == nil {
      guard let mailbox = mine.own.first(where: { $0.row == copy.int(1) }),
        let file = messageFile(copy.int(0), in: "\(folder)/\(mailbox.account)", mailbox),
        let whole = message(in: file)
      else { continue }
      let part = whole.prefix(mostOfMessage)
      found[row.int(0)] = MailText(
        id: row.int(0), account: mailbox.account, source: part.base64EncodedString(), cut: part.count < whole.count)
    }
  }
  return ids.compactMap { found[$0] }
}

/// `<mailbox>.mbox/<id>/Data/3/2/1/Messages/123456.emlx`: the thousands of the
/// message's number, digit by digit from the last. One whose attachments are kept
/// apart ends in `.partial.emlx`.
func messageFile(_ id: Int, in account: String, _ mailbox: Mailbox) -> String? {
  let box = account + "/" + mailbox.path.split(separator: "/").map { "\($0).mbox" }.joined(separator: "/")
  // A server names its own mailboxes.
  if box.components(separatedBy: "/").contains("...mbox") || mailbox.path.contains("\0") { return nil }
  let digits = id < 1000 ? "" : String(id / 1000).reversed().map { "\($0)/" }.joined()
  let stores = (try? FileManager.default.contentsOfDirectory(atPath: box)) ?? []
  for store in stores where !store.hasSuffix(".mbox") {
    for ending in ["emlx", "partial.emlx"] {
      let file = "\(box)/\(store)/Data/\(digits)Messages/\(id).\(ending)"
      if FileManager.default.fileExists(atPath: file) { return file }
    }
  }
  return nil
}

/// The message in an `.emlx` file: its length on the first line, the message, and
/// then Mail's own notes on it.
func message(in file: String) -> Data? {
  guard let all = try? Data(contentsOf: URL(fileURLWithPath: file), options: .mappedIfSafe),
    let end = all.firstIndex(of: 0x0A),
    let length = Int(String(decoding: all[..<end], as: UTF8.self).trimmingCharacters(in: .whitespaces))
  else { return nil }
  return all[(end + 1)...].prefix(length)
}

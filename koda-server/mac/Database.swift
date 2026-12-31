// The databases that Mail and Messages keep, opened to read only.
import Foundation
import SQLite3

/// The user's home folder. A test gives another, with made-up data in it.
let home = getenv("KODA_READER_HOME").map { String(cString: $0) } ?? NSHomeDirectory()

/// Whether macOS lets the reader open the file at `path`, under the home folder.
/// It asks nobody: the user turns Full Disk Access on by themselves. Older
/// versions of macOS put the reader on that list at the first try; since about
/// 27.3 the user has to add it.
func fileAccess(_ path: String, of app: String) throws -> String {
  let file = open("\(home)/\(path)", O_RDONLY)
  if file >= 0 {
    close(file)
    return "granted"
  }
  if errno == EPERM || errno == EACCES { return "notAsked" }
  throw Failure(why: "\(app) keeps nothing on this Mac")
}

final class Database {
  private var handle: OpaquePointer?

  /// Opened while the app that owns it writes to it. Where nothing beside the file
  /// says that anybody does, and it can't be opened so, it is read as it is.
  init(_ path: String) throws {
    let file = URL(fileURLWithPath: "\(home)/\(path)").absoluteString
    for how in ["mode=ro", "mode=ro&immutable=1"] {
      if sqlite3_open_v2("\(file)?\(how)", &handle, SQLITE_OPEN_READONLY | SQLITE_OPEN_URI, nil) == SQLITE_OK {
        sqlite3_busy_timeout(handle, 3000)
        if sqlite3_exec(handle, "SELECT 1 FROM sqlite_master LIMIT 1", nil, nil, nil) == SQLITE_OK { return }
      }
      let failed = sqlite3_errcode(handle)
      let name = (path as NSString).lastPathComponent
      if failed == SQLITE_BUSY || failed == SQLITE_LOCKED {
        sqlite3_close(handle)
        handle = nil
        throw Failure(why: "\(name) is in use just now; try again in a moment")
      }
      // Read as it is, it would lack what was written last.
      if FileManager.default.fileExists(atPath: "\(home)/\(path)-wal") && how == "mode=ro" {
        sqlite3_close(handle)
        handle = nil
        throw Failure(why: "the file \(name) can't be read while its app writes to it")
      }
      sqlite3_close(handle)
      handle = nil
    }
    throw Failure(why: "the file \((path as NSString).lastPathComponent) can't be read")
  }

  deinit { sqlite3_close(handle) }

  /// The rows of `sql`, whose `?` stand for `values`: numbers or text.
  func rows(_ sql: String, _ values: [Any] = []) throws -> [Row] {
    var statement: OpaquePointer?
    guard sqlite3_prepare_v2(handle, sql, -1, &statement, nil) == SQLITE_OK else {
      // Says which table or column isn't there, and nothing of what is in them.
      throw Failure(why: "this macOS keeps it another way: \(String(cString: sqlite3_errmsg(handle)))")
    }
    defer { sqlite3_finalize(statement) }
    for (at, value) in values.enumerated() {
      let at = Int32(at + 1)
      if let number = value as? Int {
        sqlite3_bind_int64(statement, at, Int64(number))
      } else {
        // Copied by SQLite, as the text goes when this returns.
        sqlite3_bind_text(statement, at, "\(value)", -1, unsafeBitCast(-1, to: sqlite3_destructor_type.self))
      }
    }
    var found: [Row] = []
    while true {
      switch sqlite3_step(statement) {
      case SQLITE_ROW: found.append(Row(statement))
      case SQLITE_DONE: return found
      default: throw Failure(why: "reading stopped: \(String(cString: sqlite3_errmsg(handle)))")
      }
    }
  }
}

struct Row {
  private var values: [Any?] = []

  init(_ statement: OpaquePointer?) {
    for column in 0..<sqlite3_column_count(statement) {
      switch sqlite3_column_type(statement, column) {
      case SQLITE_INTEGER: values.append(Int(sqlite3_column_int64(statement, column)))
      case SQLITE_TEXT: values.append(String(cString: sqlite3_column_text(statement, column)))
      case SQLITE_BLOB:
        let bytes = sqlite3_column_blob(statement, column)
        values.append(bytes.map { Data(bytes: $0, count: Int(sqlite3_column_bytes(statement, column))) })
      default: values.append(nil)
      }
    }
  }

  func int(_ at: Int) -> Int { values[at] as? Int ?? 0 }
  func text(_ at: Int) -> String { values[at] as? String ?? "" }
  func data(_ at: Int) -> Data? { values[at] as? Data }
}

/// As many `?` as there are `values`, for a list in SQL.
func marks(_ values: [Any]) -> String {
  values.map { _ in "?" }.joined(separator: ",")
}

import CoreGraphics
import CoreText
import Foundation
// unpack.swift IN.woff2 OUT.ttf: the font's tables as macOS reads them, in a plain sfnt file.
let a = CommandLine.arguments
let ds = CTFontManagerCreateFontDescriptorsFromData(try! Data(contentsOf: URL(fileURLWithPath: a[1])) as CFData) as! [CTFontDescriptor]
let font = CTFontCopyGraphicsFont(CTFontCreateWithFontDescriptor(ds[0], 16, nil), nil)
let list = font.tableTags!; let tags = (0..<CFArrayGetCount(list)).map { UInt32(truncatingIfNeeded: UInt(bitPattern: CFArrayGetValueAtIndex(list, $0))) }.sorted()
func be32(_ x: UInt32) -> [UInt8] { [24, 16, 8, 0].map { UInt8(truncatingIfNeeded: x >> UInt32($0)) } }
func be16(_ x: Int) -> [UInt8] { [UInt8(x >> 8), UInt8(x & 255)] }
let tables = tags.compactMap { t in font.table(for: t).map { (t, [UInt8]($0 as Data)) } }
let n = tables.count, e = Int(log2(Double(n))), r = 16 << e
var head = [0, 1, 0, 0] as [UInt8]; head += be16(n) + be16(r) + be16(e) + be16(n * 16 - r)
var at = 12 + 16 * n, body = [UInt8]()
for (t, d) in tables {
  var p = d; while p.count % 4 != 0 { p.append(0) }
  var sum: UInt32 = 0; for i in stride(from: 0, to: p.count, by: 4) { sum = sum &+ (UInt32(p[i]) << 24 | UInt32(p[i+1]) << 16 | UInt32(p[i+2]) << 8 | UInt32(p[i+3])) }
  head += be32(t) + be32(sum) + be32(UInt32(at)) + be32(UInt32(d.count)); at += p.count; body += p
}
try! Data(head + body).write(to: URL(fileURLWithPath: a[2])); print(a[2], n, "tables", tags.map { String(bytes: be32($0), encoding: .ascii)! })

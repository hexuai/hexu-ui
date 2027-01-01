// Ends with an error unless hexu has a window on the screen: swift macos/window-check.swift
import CoreGraphics
import Foundation

let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
let windows = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] ?? []
let mine = windows.filter {
    $0[kCGWindowOwnerName as String] as? String == "hexu" && $0[kCGWindowLayer as String] as? Int == 0
}
for window in mine { print(window[kCGWindowOwnerPID as String] ?? "", window[kCGWindowBounds as String] ?? "") }
exit(mine.isEmpty ? 1 : 0)

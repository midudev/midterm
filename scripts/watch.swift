// Cola serial para que dos compilaciones nunca se pisen. Los eventos recibidos durante
// una compilación se agrupan en otra al terminar, incluso con guardados atómicos.
import CoreServices
import Foundation

let root = FileManager.default.currentDirectoryPath + "/"
let watched = CommandLine.arguments.dropFirst().map { root + $0 }
let queue = DispatchQueue(label: "dev.midu.midterm.watch")
var pending: DispatchWorkItem?

func build(_ mode: String) {
    let process = Process()
    process.executableURL = URL(fileURLWithPath: "/bin/bash")
    process.arguments = ["scripts/watch.sh", mode]
    do {
        try process.run()
        process.waitUntilExit()
    } catch {
        NSLog("Error al lanzar la compilación: %@", String(describing: error))
    }
}

let flags = kFSEventStreamCreateFlagFileEvents | kFSEventStreamCreateFlagUseCFTypes
let callback: FSEventStreamCallback = { _, _, count, paths, flags, _ in
    let paths = unsafeBitCast(paths, to: NSArray.self) as! [String]
    for i in 0..<count {
        let path = paths[i]
        let lost = flags[i] & UInt32(kFSEventStreamEventFlagMustScanSubDirs) != 0
        if lost || (!path.hasSuffix("/.DS_Store") && watched.contains { path == $0 || path.hasPrefix($0 + "/") }) {
            pending?.cancel()
            let job = DispatchWorkItem { build("--build") }
            pending = job
            queue.asyncAfter(deadline: .now() + .milliseconds(120), execute: job)
            return
        }
    }
}

guard let stream = FSEventStreamCreate(nil, callback, nil, [root] as CFArray,
    FSEventStreamEventId(kFSEventStreamEventIdSinceNow), 0.05, FSEventStreamCreateFlags(flags)) else { exit(1) }
FSEventStreamSetExclusionPaths(stream, [root + "target", root + ".git"] as CFArray)
FSEventStreamSetDispatchQueue(stream, queue)
guard FSEventStreamStart(stream) else { exit(1) }
queue.async { build("--initial") }
dispatchMain()

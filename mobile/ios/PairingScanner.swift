import SwiftUI
import VisionKit

struct PairingScanner: UIViewControllerRepresentable {
    enum ScanError: Error { case unavailable }

    let finish: (Result<String, ScanError>) -> Void

    func makeCoordinator() -> Coordinator { Coordinator(finish: finish) }

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let scanner = DataScannerViewController(
            recognizedDataTypes: [.barcode(symbologies: [.qr])],
            isHighlightingEnabled: true
        )
        let coordinator = context.coordinator
        scanner.delegate = coordinator
        DispatchQueue.main.async {
            guard !coordinator.finished else { return }
            do { try scanner.startScanning() }
            catch { coordinator.complete(.failure(.unavailable), scanner: scanner) }
        }
        return scanner
    }

    func updateUIViewController(_ scanner: DataScannerViewController, context: Context) {}

    static func dismantleUIViewController(_ scanner: DataScannerViewController, coordinator: Coordinator) {
        coordinator.finished = true
        scanner.stopScanning()
    }

    @MainActor final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        let finish: (Result<String, ScanError>) -> Void
        var finished = false

        init(finish: @escaping (Result<String, ScanError>) -> Void) { self.finish = finish }

        func complete(_ result: Result<String, ScanError>, scanner: DataScannerViewController) {
            guard !finished else { return }
            finished = true
            scanner.stopScanning()
            finish(result)
        }

        func dataScanner(_ scanner: DataScannerViewController, didAdd addedItems: [RecognizedItem], allItems: [RecognizedItem]) {
            for item in addedItems {
                if case .barcode(let barcode) = item, let link = barcode.payloadStringValue {
                    complete(.success(link), scanner: scanner)
                    return
                }
            }
        }

        func dataScanner(_ scanner: DataScannerViewController, becameUnavailableWithError error: DataScannerViewController.ScanningUnavailable) {
            complete(.failure(.unavailable), scanner: scanner)
        }
    }
}

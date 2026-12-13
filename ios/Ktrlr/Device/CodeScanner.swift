import AVFoundation
import SwiftUI
import UIKit

/// The camera sheet of Scan a code. It ends with the first ktrlr pairing link it sees; other codes are ignored.
struct CodeScannerSheet: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL
    let found: (String) -> Void
    @State private var access = AVCaptureDevice.authorizationStatus(for: .video)

    var body: some View {
        NavigationStack {
            Group {
                switch access {
                case .authorized:
                    CodeScanner(found: found)
                        .ignoresSafeArea(edges: .bottom)
                        .overlay(alignment: .bottom) {
                            Text("Point the camera at the code on the desktop")
                                .font(.subheadline)
                                .padding(.horizontal, 14)
                                .padding(.vertical, 8)
                                .background(.regularMaterial, in: Capsule())
                                .padding(.bottom, 32)
                        }
                case .notDetermined:
                    ProgressView()
                default:
                    ContentUnavailableView {
                        Label("No camera access", systemImage: "camera")
                    } description: {
                        Text("Allow the camera for Ktrlr in Settings, or paste the pairing link instead.")
                    } actions: {
                        Button("Open Settings") {
                            if let url = URL(string: UIApplication.openSettingsURLString) { openURL(url) }
                        }
                    }
                }
            }
            .navigationTitle("Scan a code")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                }
            }
        }
        .task {
            if access == .notDetermined {
                access = await AVCaptureDevice.requestAccess(for: .video) ? .authorized : .denied
            }
        }
    }
}

struct CodeScanner: UIViewControllerRepresentable {
    static var hasCamera: Bool { AVCaptureDevice.default(for: .video) != nil }

    let found: (String) -> Void

    func makeUIViewController(context: Context) -> CodeScannerController {
        CodeScannerController(found: found)
    }

    func updateUIViewController(_ controller: CodeScannerController, context: Context) {}
}

final class CodeScannerController: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
    /// The session starts and stops off the main thread, where AVFoundation wants its blocking calls.
    private struct Capture: @unchecked Sendable {
        let session = AVCaptureSession()
    }

    private let capture = Capture()
    private let queue = DispatchQueue(label: "app.ktrlr.ios.scanner")
    private let found: (String) -> Void
    private var preview: AVCaptureVideoPreviewLayer?
    private var done = false

    init(found: @escaping (String) -> Void) {
        self.found = found
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not from a nib") }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black
        let session = capture.session
        guard let camera = AVCaptureDevice.default(for: .video), let input = try? AVCaptureDeviceInput(device: camera), session.canAddInput(input) else { return }
        session.addInput(input)
        let output = AVCaptureMetadataOutput()
        guard session.canAddOutput(output) else { return }
        session.addOutput(output)
        output.setMetadataObjectsDelegate(self, queue: .main)
        output.metadataObjectTypes = [.qr]
        let layer = AVCaptureVideoPreviewLayer(session: session)
        layer.videoGravity = .resizeAspectFill
        view.layer.addSublayer(layer)
        preview = layer
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        preview?.frame = view.bounds
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        queue.async { [capture] in capture.session.startRunning() }
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        queue.async { [capture] in capture.session.stopRunning() }
    }

    nonisolated func metadataOutput(_ output: AVCaptureMetadataOutput, didOutput objects: [AVMetadataObject], from connection: AVCaptureConnection) {
        let texts = objects.compactMap { ($0 as? AVMetadataMachineReadableCodeObject)?.stringValue }
        // The delegate queue is the main queue (set in viewDidLoad).
        MainActor.assumeIsolated {
            guard !done, let code = texts.first(where: { $0.hasPrefix("ktrlr://pair#") }) else { return }
            done = true
            found(code)
        }
    }
}

import CoreImage
import PhotosUI
import AVFoundation
import SwiftUI
import VisionKit

@main
struct HEXU_UI {
    static func main() {
        NotificationCenter.default.addObserver(
            forName: UIResponder.keyboardWillChangeFrameNotification,
            object: nil,
            queue: .main
        ) { notification in
            guard let window = appWindow(),
                  let frame = notification.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect
            else { return }
            let overlap = window.bounds.intersection(window.convert(frame, from: nil))
            hexu_ui_ios_keyboard_height(overlap.isNull ? 0 : Float(overlap.height))
        }
        NotificationCenter.default.addObserver(
            forName: UIResponder.keyboardWillHideNotification,
            object: nil,
            queue: .main
        ) { _ in hexu_ui_ios_keyboard_height(0) }
        exit(hexu_ui_run_ios())
    }
}

private func appWindow() -> UIWindow? {
    UIApplication.shared.connectedScenes
        .compactMap { $0 as? UIWindowScene }
        .flatMap(\.windows)
        .first(where: \.isKeyWindow)
}

@objc(HexuWindowSceneDelegate)
final class HexuWindowSceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    private static weak var sceneDelegate: HexuWindowSceneDelegate?
    private static weak var renderView: UIView?

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
        guard let scene = scene as? UIWindowScene else { return }
        let bootstrap = UIWindow(windowScene: scene)
        bootstrap.rootViewController = UIViewController()
        bootstrap.rootViewController?.view.backgroundColor = .systemBackground
        window = bootstrap
        Self.sceneDelegate = self
        bootstrap.makeKeyAndVisible()
        Self.attachIfReady()
    }

    static func setRenderView(_ view: UIView) {
        renderView = view
        attachIfReady()
    }

    private static func attachIfReady() {
        guard let delegate = sceneDelegate, let scene = delegate.window?.windowScene,
              let renderWindow = renderView?.window, delegate.window !== renderWindow else { return }
        delegate.window?.isHidden = true
        renderWindow.windowScene = scene
        renderWindow.frame = scene.coordinateSpace.bounds
        delegate.window = renderWindow
        renderWindow.makeKeyAndVisible()
        showConnection()
    }
}

@_cdecl("hexu_ui_attach_window")
func attachWindow(_ view: UnsafeMutableRawPointer) {
    let renderView = Unmanaged<UIView>.fromOpaque(view).takeUnretainedValue()
    DispatchQueue.main.async {
        HexuWindowSceneDelegate.setRenderView(renderView)
    }
}

@_cdecl("hexu_ui_ios_log")
func iosLog(_ bytes: UnsafePointer<UInt8>, _ length: Int) {
    NSLog("%@", String(decoding: UnsafeBufferPointer(start: bytes, count: length), as: UTF8.self))
}

@_cdecl("hexu_ui_ios_safe_area")
func safeArea(_ values: UnsafeMutablePointer<Float>) -> Bool {
    guard let window = appWindow() else { return false }
    let insets = window.safeAreaInsets
    values[0] = Float(insets.top)
    values[1] = Float(insets.left)
    values[2] = Float(insets.bottom)
    values[3] = Float(insets.right)
    return true
}

@_cdecl("hexu_ui_show_connection")
func showConnection() {
    DispatchQueue.main.async {
        guard let root = appWindow()?.rootViewController,
              root.presentedViewController == nil else { return }
        let controller = UIHostingController(rootView: ConnectionForm())
        root.present(controller, animated: true)
    }
}

@_cdecl("hexu_ui_read_pasteboard")
func readPasteboard(_ image: Bool, _ length: UnsafeMutablePointer<Int>) -> UnsafeMutablePointer<UInt8>? {
    let data = image ? UIPasteboard.general.image?.pngData() : UIPasteboard.general.string?.data(using: .utf8)
    guard let data, !data.isEmpty, let storage = malloc(data.count) else { return nil }
    let bytes = storage.assumingMemoryBound(to: UInt8.self)
    data.copyBytes(to: bytes, count: data.count)
    length.pointee = data.count
    return bytes
}

@_cdecl("hexu_ui_write_pasteboard")
func writePasteboard(_ bytes: UnsafePointer<UInt8>, _ length: Int, _ image: Bool) -> Bool {
    let data = Data(bytes: bytes, count: length)
    if image {
        guard let image = UIImage(data: data) else { return false }
        UIPasteboard.general.image = image
    } else {
        guard let text = String(data: data, encoding: .utf8) else { return false }
        UIPasteboard.general.string = text
    }
    return true
}

private struct ConnectionForm: View {
    @Environment(\.dismiss) private var dismiss
    @State private var endpoint = UserDefaults.standard.string(forKey: "endpoint") ?? ""
    @State private var password = ""
    @State private var error = ""
    @State private var scanning = false
    private let cameraError = "Camera unavailable. Allow camera access or paste a pairing link."

    @State private var photo: PhotosPickerItem?
    @FocusState private var focused: Field?
    private enum Field { case address, password }
    private let accent = Color(red: 1, green: 0.73, blue: 0.48)
    private let muted = Color(red: 0.72, green: 0.76, blue: 0.87)
    private let navy = Color(red: 13/255, green: 20/255, blue: 40/255)

    var body: some View {
        let supportsCamera = DataScannerViewController.isSupported
        ScrollView {
            VStack(spacing: 0) {
                Image(uiImage: Self.harbor)
                    .resizable().interpolation(.none).aspectRatio(360/168, contentMode: .fit)
                    .accessibilityHidden(true)
                    .overlay(alignment: .topTrailing) {
                        Button { dismiss() } label: {
                            Image(systemName: "xmark").font(.headline)
                                .frame(width: 34, height: 34)
                                .background(navy.opacity(0.84), in: Circle())
                                .frame(width: 48, height: 48)
                        }
                        .padding(10)
                        .accessibilityLabel("Cancel")
                    }
                VStack(alignment: .leading, spacing: 20) {
                    Text("Connect to Paseo")
                        .font(.largeTitle.bold()).fontDesign(.rounded)
                        .accessibilityAddTraits(.isHeader)
                    HStack(spacing: 12) {
                        if supportsCamera {
                            Button(action: scan) {
                                Label("Scan QR code", systemImage: "qrcode.viewfinder")
                                    .frame(maxWidth: .infinity)
                            }
                            .buttonStyle(PairButton())
                        }
                        PhotosPicker(selection: $photo, matching: .images) {
                            if supportsCamera {
                                Image(systemName: "photo").frame(minWidth: 26)
                            } else {
                                Label("Choose QR image", systemImage: "photo")
                                    .frame(maxWidth: .infinity)
                            }
                        }
                        .buttonStyle(PairButton())
                        .accessibilityLabel("Choose QR image")
                    }
                    HStack(spacing: 14) {
                        muted.opacity(0.25).frame(height: 1)
                        Text("or enter manually").fixedSize().font(.subheadline).foregroundStyle(muted)
                        muted.opacity(0.25).frame(height: 1)
                    }
                    field("Daemon URL or pairing link", icon: "link", id: .address) {
                        TextField("Daemon URL or pairing link", text: $endpoint, prompt: Text("wss://host/ws").foregroundColor(muted))
                            .keyboardType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled()
                            .focused($focused, equals: .address)
                            .submitLabel(.next).onSubmit { focused = .password }
                            .accessibilityLabel("Daemon URL or pairing link")
                        if !endpoint.isEmpty {
                            Button {
                                endpoint = ""
                                focused = .address
                            } label: {
                                Image(systemName: "xmark.circle.fill").frame(width: 44, height: 44)
                            }.foregroundStyle(muted).accessibilityLabel("Clear address")
                        }
                    }
                    field("Password (optional)", icon: "lock", id: .password) {
                        SecureField("Password (optional)", text: $password, prompt: Text("Enter password").foregroundColor(muted))
                            .focused($focused, equals: .password)
                            .submitLabel(.go).onSubmit { if !address.isEmpty { connect() } }
                    }
                    if !error.isEmpty {
                        Text(error).foregroundStyle(Color(red: 1, green: 0.65, blue: 0.62))
                    } else if address.lowercased().hasPrefix("ws://") {
                        Label("Unencrypted connection. Use wss:// outside a trusted network.", systemImage: "exclamationmark.shield")
                            .font(.footnote).foregroundStyle(muted)
                    }
                    Button(action: connect) {
                        Text("Connect")
                            .font(.headline).frame(maxWidth: .infinity).padding(.vertical, 16)
                            .background(accent.opacity(address.isEmpty ? 0.5 : 1), in: RoundedRectangle(cornerRadius: 15))
                            .foregroundStyle(navy)
                    }.disabled(address.isEmpty)
                }
                .padding(.horizontal, 24).padding(.top, 12).padding(.bottom, 24)
                .frame(maxWidth: 580)
            }
        }
        .scrollDismissesKeyboard(.interactively)
        .background(navy.ignoresSafeArea())
        .foregroundStyle(.white)
        .environment(\.colorScheme, .dark)
        .preferredColorScheme(.dark)
        .tint(accent)
        .onChange(of: endpoint) { error = "" }
        .onChange(of: password) { error = "" }
        .task(id: photo) {
            guard let selected = photo else { return }
            let previousAddress = endpoint
            let data = try? await selected.loadTransferable(type: Data.self)
            let link = await Self.readCode(data)
            guard !Task.isCancelled else { return }
            photo = nil
            guard endpoint == previousAddress else { return }
            if let link {
                endpoint = link
                error = ""
            } else {
                error = "No Paseo code found. Choose a clearer image or paste the pairing link."
            }
        }
        .sheet(isPresented: $scanning) {
            NavigationStack {
                PairingScanner { result in
                    scanning = false
                    switch result {
                    case .success(let link):
                        endpoint = link
                        error = ""
                    case .failure:
                        error = cameraError
                    }
                }
                .navigationTitle("Scan QR code")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Cancel") { scanning = false }
                    }
                }
            }
        }
    }

    private static let harbor = Bundle.main.path(forResource: "harbor", ofType: "png")
        .flatMap(UIImage.init(contentsOfFile:)) ?? UIImage()

    private var address: String { endpoint.trimmingCharacters(in: .whitespacesAndNewlines) }

    private struct PairButton: ButtonStyle {
        func makeBody(configuration: Configuration) -> some View {
            configuration.label.font(.headline).foregroundStyle(.white)
                .padding(.horizontal, 16).frame(minHeight: 54)
                .background(.white.opacity(configuration.isPressed ? 0.22 : 0.09),
                            in: RoundedRectangle(cornerRadius: 15))
        }
    }

    private func field<Content: View>(_ label: String, icon: String, id: Field,
                                     @ViewBuilder input: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(label).font(.subheadline.weight(.semibold)).foregroundStyle(muted)
                .accessibilityHidden(true)
            HStack(spacing: 12) {
                Image(systemName: icon).frame(width: 20).foregroundStyle(muted).accessibilityHidden(true)
                input()
            }
            .padding(.leading, 16).padding(.trailing, 8).frame(minHeight: 54)
            .background(.white.opacity(0.05), in: RoundedRectangle(cornerRadius: 14))
            .overlay {
                RoundedRectangle(cornerRadius: 14)
                    .stroke(focused == id ? accent : muted.opacity(0.28), lineWidth: 1)
                    .allowsHitTesting(false)
            }
        }
    }

    nonisolated private static func readCode(_ data: Data?) async -> String? {
        guard let data, let image = CIImage(data: data),
              let detector = CIDetector(ofType: CIDetectorTypeQRCode, context: nil,
                                        options: [CIDetectorAccuracy: CIDetectorAccuracyHigh])
        else { return nil }
        return detector.features(in: image).compactMap { ($0 as? CIQRCodeFeature)?.messageString }
            .first { hexu_ui_ios_connection_kind($0) != 0 }
    }

    private func scan() {
        Task {
            if AVCaptureDevice.authorizationStatus(for: .video) == .notDetermined {
                _ = await AVCaptureDevice.requestAccess(for: .video)
            }
            guard DataScannerViewController.isAvailable else {
                error = cameraError
                return
            }
            scanning = true
        }
    }

    private func connect() {
        let input = address
        let kind = hexu_ui_ios_connection_kind(input)
        guard kind != 0 else {
            error = "Enter a WebSocket URL or a valid Paseo pairing link"
            return
        }
        if kind == 2 {
            UserDefaults.standard.set(input, forKey: "endpoint")
        }
        hexu_ui_ios_connect(input, password)
        dismiss()
    }
}

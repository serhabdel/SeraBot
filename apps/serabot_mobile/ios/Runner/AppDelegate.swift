import Flutter
import UIKit
import AuthenticationServices
import Foundation

@main
@objc class AppDelegate: FlutterAppDelegate, FlutterImplicitEngineDelegate {
  private var webAuthnChannel: FlutterMethodChannel?
  private var webAuthnHandler: WebAuthnChannelHandler?

  override func application(
    _ application: UIApplication,
    didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
  ) -> Bool {
    return super.application(application, didFinishLaunchingWithOptions: launchOptions)
  }

  func didInitializeImplicitFlutterEngine(_ engineBridge: FlutterImplicitEngineBridge) {
    GeneratedPluginRegistrant.register(with: engineBridge.pluginRegistry)

    let handler = WebAuthnChannelHandler()
    let channel = FlutterMethodChannel(
      name: "serabot/webauthn",
      binaryMessenger: engineBridge.applicationRegistrar.messenger()
    )
    channel.setMethodCallHandler { call, result in
      handler.handle(call, result: result)
    }
    webAuthnHandler = handler
    webAuthnChannel = channel
  }
}

private enum WebAuthnChannelError: Error {
  case badArgs(String)
  case ceremonyFailed(String)
}

private enum WebAuthnCeremony {
  case registration
  case assertion
}

/// Owns the single ASAuthorizationController ceremony that can be in flight.
/// ASAuthorizationController and its presentation UI must be used on the main thread.
private final class WebAuthnChannelHandler: NSObject,
  ASAuthorizationControllerDelegate, ASAuthorizationControllerPresentationContextProviding {

  private struct RegistrationOptions {
    let challenge: Data
    let relyingPartyID: String
    let userID: Data
    let userName: String
    let userDisplayName: String
    let userVerification: String
  }

  private struct AssertionOptions {
    let challenge: Data
    let relyingPartyID: String
    let allowedCredentialIDs: [Data]
    let userVerification: String
  }

  private var pendingResult: FlutterResult?
  private var pendingMethod: WebAuthnCeremony?
  private var pendingController: ASAuthorizationController?
  private var presentationWindow: UIWindow?

  func handle(_ call: FlutterMethodCall, result: @escaping FlutterResult) {
    // Flutter method calls and ASAuthorizationController presentation are main-thread APIs.
    DispatchQueue.main.async {
      self.handleOnMain(call, result: result)
    }
  }

  private func handleOnMain(_ call: FlutterMethodCall, result: @escaping FlutterResult) {
    guard call.method == "createCredential" || call.method == "getAssertion" else {
      result(FlutterMethodNotImplemented)
      return
    }

    guard let arguments = call.arguments as? [String: Any],
      let options = arguments["options"] as? [String: Any] else {
      fail(result, code: "bad_args", message: "args.options must be a dictionary")
      return
    }

    do {
      switch call.method {
      case "createCredential":
        if #available(iOS 16.0, *) {
          try startRegistration(options, result: result)
        } else {
          fail(result, code: "unsupported_os", message: "WebAuthn requires iOS 16.0 or later")
        }
      case "getAssertion":
        if #available(iOS 16.0, *) {
          try startAssertion(options, result: result)
        } else {
          fail(result, code: "unsupported_os", message: "WebAuthn requires iOS 16.0 or later")
        }
      default:
        result(FlutterMethodNotImplemented)
      }
    } catch let error as WebAuthnChannelError {
      switch error {
      case .badArgs(let message):
        fail(result, code: "bad_args", message: message)
      case .ceremonyFailed(let message):
        fail(result, code: "ceremony_failed", message: message)
      }
    } catch {
      fail(result, code: "ceremony_failed", message: "Invalid WebAuthn request")
    }
  }

  @available(iOS 16.0, *)
  private func startRegistration(_ options: [String: Any], result: @escaping FlutterResult) throws {
    let parsed = try Self.registrationOptions(from: options)
    let provider = ASAuthorizationPlatformPublicKeyCredentialProvider(
      relyingPartyIdentifier: parsed.relyingPartyID
    )
    // Apple's platform-provider method takes the user name, not rp.name.
    let request = provider.createCredentialRegistrationRequest(
      challenge: parsed.challenge,
      name: parsed.userName,
      userID: parsed.userID
    )
    request.displayName = parsed.userDisplayName
    request.userVerificationPreference = Self.userVerificationPreference(parsed.userVerification)
    // The contract requests none attestation. Other attestation kinds are rejected while parsing.
    request.attestationPreference = .none

    // rp.name, pubKeyCredParams, timeout, and residentKey have no equivalent on this
    // platform request. The system passkey sheet owns those platform behaviors.
    let controller = ASAuthorizationController(authorizationRequests: [request])
    try begin(controller, method: .registration, result: result)
  }

  @available(iOS 16.0, *)
  private func startAssertion(_ options: [String: Any], result: @escaping FlutterResult) throws {
    let parsed = try Self.assertionOptions(from: options)
    let provider = ASAuthorizationPlatformPublicKeyCredentialProvider(
      relyingPartyIdentifier: parsed.relyingPartyID
    )
    let request = provider.createCredentialAssertionRequest(challenge: parsed.challenge)
    request.userVerificationPreference = Self.userVerificationPreference(parsed.userVerification)
    if !parsed.allowedCredentialIDs.isEmpty {
      request.allowedCredentials = parsed.allowedCredentialIDs.map {
        ASAuthorizationPlatformPublicKeyCredentialDescriptor(credentialID: $0)
      }
    }
    // An empty allowCredentials list intentionally leaves the request discoverable.
    // ASAuthorizationController does not expose the WebAuthn timeout value.
    let controller = ASAuthorizationController(authorizationRequests: [request])
    try begin(controller, method: .assertion, result: result)
  }

  private func begin(
    _ controller: ASAuthorizationController,
    method: WebAuthnCeremony,
    result: @escaping FlutterResult
  ) throws {
    guard pendingResult == nil && pendingController == nil else {
      throw WebAuthnChannelError.ceremonyFailed("Another WebAuthn ceremony is already in progress")
    }
    guard let window = Self.keyWindow() else {
      throw WebAuthnChannelError.ceremonyFailed("No key window is available for WebAuthn presentation")
    }

    presentationWindow = window
    pendingResult = result
    pendingMethod = method
    pendingController = controller
    controller.delegate = self
    controller.presentationContextProvider = self
    controller.performRequests()
  }

  func authorizationController(
    controller: ASAuthorizationController,
    didCompleteWithAuthorization authorization: ASAuthorization
  ) {
    DispatchQueue.main.async {
      self.completeAuthorization(controller, authorization)
    }
  }

  func authorizationController(
    controller: ASAuthorizationController,
    didCompleteWithError error: Error
  ) {
    DispatchQueue.main.async {
      self.completeError(controller, error)
    }
  }

  func presentationAnchor(for controller: ASAuthorizationController) -> ASPresentationAnchor {
    if let window = presentationWindow ?? Self.keyWindow() {
      return window
    }
    // begin() requires a key window and retains it until completion. This fallback
    // only covers a window being torn down while the system asks for the anchor.
    return UIWindow(frame: .zero)
  }

  private func completeAuthorization(
    _ controller: ASAuthorizationController,
    _ authorization: ASAuthorization
  ) {
    guard let pending = takePending(for: controller) else { return }

    if #available(iOS 16.0, *) {
      do {
        let response: [String: Any]
        switch pending.method {
        case .registration:
          guard let credential = authorization.credential
            as? ASAuthorizationPlatformPublicKeyCredentialRegistration else {
            throw WebAuthnChannelError.ceremonyFailed("Unexpected registration credential type")
          }
          response = try Self.registrationResponse(credential)
        case .assertion:
          guard let credential = authorization.credential
            as? ASAuthorizationPlatformPublicKeyCredentialAssertion else {
            throw WebAuthnChannelError.ceremonyFailed("Unexpected assertion credential type")
          }
          response = try Self.assertionResponse(credential)
        }
        pending.result(response)
      } catch let error as WebAuthnChannelError {
        switch error {
        case .badArgs(let message):
          fail(pending.result, code: "bad_args", message: message)
        case .ceremonyFailed(let message):
          fail(pending.result, code: "ceremony_failed", message: message)
        }
      } catch {
        fail(pending.result, code: "ceremony_failed", message: "WebAuthn ceremony failed")
      }
    } else {
      fail(pending.result, code: "unsupported_os", message: "WebAuthn requires iOS 16.0 or later")
    }
  }

  private func completeError(_ controller: ASAuthorizationController, _ error: Error) {
    guard let pending = takePending(for: controller) else { return }
    let nsError = error as NSError
    // Authorization controller errors use ASAuthorizationError.Code values.
    if nsError.domain == ASAuthorizationErrorDomain
      && nsError.code == ASAuthorizationError.canceled.rawValue {
      fail(pending.result, code: "canceled", message: "WebAuthn ceremony was canceled")
    } else {
      fail(pending.result, code: "ceremony_failed", message: "WebAuthn ceremony failed")
    }
  }

  private func takePending(
    for controller: ASAuthorizationController
  ) -> (result: FlutterResult, method: WebAuthnCeremony)? {
    guard pendingController === controller,
      let result = pendingResult,
      let method = pendingMethod else {
      return nil
    }

    pendingResult = nil
    pendingMethod = nil
    pendingController = nil
    presentationWindow = nil
    return (result, method)
  }

  private func fail(_ result: FlutterResult, code: String, message: String) {
    result(FlutterError(code: code, message: message, details: nil))
  }

  @available(iOS 16.0, *)
  private static func registrationResponse(
    _ credential: ASAuthorizationPlatformPublicKeyCredentialRegistration
  ) throws -> [String: Any] {
    guard let attestationObject = credential.rawAttestationObject else {
      throw WebAuthnChannelError.ceremonyFailed("Registration response has no attestation object")
    }
    let id = encodeBase64URL(credential.credentialID)
    return [
      "id": id,
      "rawId": id,
      "type": "public-key",
      "response": [
        "attestationObject": encodeBase64URL(attestationObject),
        "clientDataJSON": encodeBase64URL(credential.rawClientDataJSON)
      ]
    ]
  }

  @available(iOS 16.0, *)
  private static func assertionResponse(
    _ credential: ASAuthorizationPlatformPublicKeyCredentialAssertion
  ) throws -> [String: Any] {
    // These are implicitly unwrapped optionals in the Objective-C API; validate them
    // instead of trapping if the system returns an incomplete assertion.
    guard let signature = credential.signature,
      let authenticatorData = credential.rawAuthenticatorData else {
      throw WebAuthnChannelError.ceremonyFailed("Assertion response is incomplete")
    }
    let id = encodeBase64URL(credential.credentialID)
    return [
      "id": id,
      "rawId": id,
      "type": "public-key",
      "response": [
        "authenticatorData": encodeBase64URL(authenticatorData),
        "clientDataJSON": encodeBase64URL(credential.rawClientDataJSON),
        "signature": encodeBase64URL(signature)
      ]
    ]
  }

  private static func registrationOptions(from options: [String: Any]) throws -> RegistrationOptions {
    let challenge = try decodeBase64URL(requiredString(options, "challenge"), field: "challenge")

    let rp = try requiredDictionary(options, "rp")
    let relyingPartyID = try requiredString(rp, "id")
    _ = try optionalString(rp, "name") // Validate metadata; the native API has no rp.name field.

    let user = try requiredDictionary(options, "user")
    let userID = try decodeBase64URL(requiredString(user, "id"), field: "user.id")
    let userName = try requiredString(user, "name", allowEmpty: true)
    let userDisplayName = try optionalString(user, "displayName") ?? userName

    try validateCredentialParameters(options["pubKeyCredParams"])
    try validateTimeout(options["timeout"])

    let attestation = try optionalString(options, "attestation") ?? "none"
    guard ["none", "direct", "indirect"].contains(attestation) else {
      throw WebAuthnChannelError.badArgs("attestation is invalid")
    }
    guard attestation == "none" else {
      throw WebAuthnChannelError.ceremonyFailed(
        "Only none attestation is supported by the platform passkey provider"
      )
    }

    var userVerification = "preferred"
    if let selection = try optionalDictionary(options, "authenticatorSelection") {
      if let residentKey = try optionalString(selection, "residentKey") {
        guard ["required", "preferred", "discouraged"].contains(residentKey) else {
          throw WebAuthnChannelError.badArgs("authenticatorSelection.residentKey is invalid")
        }
        // Platform passkeys are discoverable; there is no residentKey preference to set.
      }
      if let requestedVerification = try optionalString(selection, "userVerification") {
        guard isUserVerification(requestedVerification) else {
          throw WebAuthnChannelError.badArgs("authenticatorSelection.userVerification is invalid")
        }
        userVerification = requestedVerification
      }
    }

    // Validate the exclusion list, but ASAuthorizationPlatformPublicKeyCredentialProvider
    // has no equivalent property. The server still rejects a duplicate credential id
    // (UNIQUE(user_id, credential_id)), so ignoring the list does not weaken registration
    // and additional distinct passkeys can be registered.
    _ = try credentialIDs(options["excludeCredentials"], field: "excludeCredentials")

    return RegistrationOptions(
      challenge: challenge,
      relyingPartyID: relyingPartyID,
      userID: userID,
      userName: userName,
      userDisplayName: userDisplayName,
      userVerification: userVerification
    )
  }

  private static func assertionOptions(from options: [String: Any]) throws -> AssertionOptions {
    let challenge = try decodeBase64URL(requiredString(options, "challenge"), field: "challenge")
    let relyingPartyID = try requiredString(options, "rpId")
    let allowedCredentialIDs = try credentialIDs(
      options["allowCredentials"], field: "allowCredentials"
    )
    let userVerification = try optionalString(options, "userVerification") ?? "preferred"
    guard isUserVerification(userVerification) else {
      throw WebAuthnChannelError.badArgs("userVerification is invalid")
    }
    try validateTimeout(options["timeout"])

    return AssertionOptions(
      challenge: challenge,
      relyingPartyID: relyingPartyID,
      allowedCredentialIDs: allowedCredentialIDs,
      userVerification: userVerification
    )
  }

  private static func requiredDictionary(_ options: [String: Any], _ key: String) throws -> [String: Any] {
    guard let value = options[key] as? [String: Any] else {
      throw WebAuthnChannelError.badArgs("\(key) must be a dictionary")
    }
    return value
  }

  private static func optionalDictionary(_ options: [String: Any], _ key: String) throws -> [String: Any]? {
    guard let value = options[key] else { return nil }
    guard let dictionary = value as? [String: Any] else {
      throw WebAuthnChannelError.badArgs("\(key) must be a dictionary")
    }
    return dictionary
  }

  private static func requiredString(
    _ options: [String: Any], _ key: String, allowEmpty: Bool = false
  ) throws -> String {
    guard let value = options[key] as? String, allowEmpty || !value.isEmpty else {
      throw WebAuthnChannelError.badArgs("\(key) must be a \(allowEmpty ? "string" : "non-empty string")")
    }
    return value
  }

  private static func optionalString(_ options: [String: Any], _ key: String) throws -> String? {
    guard let value = options[key] else { return nil }
    guard let string = value as? String else {
      throw WebAuthnChannelError.badArgs("\(key) must be a string")
    }
    return string
  }

  private static func number(_ value: Any?, field: String) throws -> NSNumber {
    if let number = value as? NSNumber { return number }
    if let number = value as? Int { return NSNumber(value: number) }
    if let number = value as? Double { return NSNumber(value: number) }
    throw WebAuthnChannelError.badArgs("\(field) must be a number")
  }

  private static func validateTimeout(_ value: Any?) throws {
    guard let value = value else { return }
    let timeout = try number(value, field: "timeout")
    guard timeout.doubleValue > 0 else {
      throw WebAuthnChannelError.badArgs("timeout must be positive")
    }
  }

  private static func validateCredentialParameters(_ value: Any?) throws {
    guard let value = value else { return }
    guard let parameters = value as? [Any], !parameters.isEmpty else {
      throw WebAuthnChannelError.badArgs("pubKeyCredParams must be a non-empty array")
    }
    for (index, value) in parameters.enumerated() {
      guard let parameter = value as? [String: Any],
        parameter["type"] as? String == "public-key" else {
        throw WebAuthnChannelError.badArgs("pubKeyCredParams[\(index)] is invalid")
      }
      _ = try number(parameter["alg"], field: "pubKeyCredParams[\(index)].alg")
    }
    // The platform provider chooses its supported credential algorithm; it does not
    // expose the WebAuthn pubKeyCredParams array.
  }

  private static func credentialIDs(_ value: Any?, field: String) throws -> [Data] {
    guard let value = value else { return [] }
    guard let values = value as? [Any] else {
      throw WebAuthnChannelError.badArgs("\(field) must be an array")
    }
    return try values.enumerated().map { index, value in
      guard let descriptor = value as? [String: Any],
        descriptor["type"] as? String == "public-key",
        let id = descriptor["id"] as? String,
        !id.isEmpty else {
        throw WebAuthnChannelError.badArgs("\(field)[\(index)] is invalid")
      }
      return try decodeBase64URL(id, field: "\(field)[\(index)].id")
    }
  }

  private static func isUserVerification(_ value: String) -> Bool {
    return ["required", "preferred", "discouraged"].contains(value)
  }

  @available(iOS 16.0, *)
  private static func userVerificationPreference(
    _ value: String
  ) -> ASAuthorizationPublicKeyCredentialUserVerificationPreference {
    switch value {
    case "required":
      return .required
    case "discouraged":
      return .discouraged
    default:
      return .preferred
    }
  }

  private static func decodeBase64URL(_ value: String, field: String) throws -> Data {
    let allowed = CharacterSet(charactersIn: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_")
    guard !value.isEmpty,
      value.unicodeScalars.allSatisfy({ allowed.contains($0) }),
      value.count % 4 != 1 else {
      throw WebAuthnChannelError.badArgs("\(field) must be unpadded base64url")
    }

    let base64 = value
      .replacingOccurrences(of: "-", with: "+")
      .replacingOccurrences(of: "_", with: "/")
    let padding = (4 - value.count % 4) % 4
    let padded = base64 + String(repeating: "=", count: padding)
    guard let data = Data(base64Encoded: padded) else {
      throw WebAuthnChannelError.badArgs("\(field) must be unpadded base64url")
    }
    return data
  }

  private static func encodeBase64URL(_ data: Data) -> String {
    return data.base64EncodedString()
      .replacingOccurrences(of: "+", with: "-")
      .replacingOccurrences(of: "/", with: "_")
      .replacingOccurrences(of: "=", with: "")
  }

  private static func keyWindow() -> UIWindow? {
    let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
    for scene in scenes where scene.activationState == .foregroundActive {
      if let window = scene.windows.first(where: { $0.isKeyWindow }) {
        return window
      }
    }
    for scene in scenes {
      if let window = scene.windows.first(where: { $0.isKeyWindow }) {
        return window
      }
    }
    return nil
  }
}

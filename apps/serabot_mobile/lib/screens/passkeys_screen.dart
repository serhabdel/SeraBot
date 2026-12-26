import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../api_client.dart';
import '../app_state.dart';
import '../models.dart';
import '../widgets.dart';

/// Passkey management for WebAuthn step-up approvals (0.75.6).
///
/// Lists the member's registered passkeys and removes them. Registration and
/// assertion ceremonies are completed by the platform passkey provider
/// (Android Credential Manager / iOS ASAuthorization) over the
/// `serabot/webauthn` method channel; `local_auth` provides the biometric
/// gate. Members without a passkey keep the single-tap approval flow.
class PasskeysScreen extends StatefulWidget {
  const PasskeysScreen({super.key, required this.app});
  final AppState app;

  @override
  State<PasskeysScreen> createState() => _PasskeysScreenState();
}

class _PasskeysScreenState extends State<PasskeysScreen> {
  List<WebAuthnCredential> _credentials = const [];
  bool _loading = true;
  String? _error;
  String? _busyId;

  static const _channel = MethodChannel('serabot/webauthn');

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    try {
      final creds = await widget.app.client.webauthnCredentials();
      if (!mounted) return;
      setState(() {
        _credentials = creds;
        _error = null;
        _loading = false;
      });
    } on ApiException catch (e) {
      if (mounted) {
        setState(() {
          _error = e.messageForUser();
          _loading = false;
        });
      }
    }
  }

  Future<void> _register() async {
    setState(() => _busyId = 'register');
    try {
      final options = await widget.app.client.webauthnRegisterOptions();
      // The platform passkey provider (Android Credential Manager / iOS
      // ASAuthorization) creates the credential; local_auth cannot sign a
      // WebAuthn challenge. The server wraps the ceremony options as
      // {"options": ...}; the native channel expects the inner object.
      final created = await _channel.invokeMethod<Map<dynamic, dynamic>>(
        'createCredential',
        {'options': options['options']},
      );
      if (created == null) {
        throw StateError('no credential returned from the platform provider');
      }
      final name = await _promptName();
      await widget.app.client.webauthnRegisterVerify(
        created.cast<String, dynamic>(),
        name,
      );
      await _load();
    } on MissingPluginException {
      _showMessage(
        'Passkey registration needs the platform passkey provider on this device',
      );
    } on ApiException catch (e) {
      _showMessage(e.messageForUser());
    } catch (e) {
      _showMessage('Registration failed: $e');
    } finally {
      if (mounted) setState(() => _busyId = null);
    }
  }

  Future<String> _promptName() async {
    final controller = TextEditingController();
    final name = await showDialog<String>(
      context: context,
      builder: (context) => AlertDialog(
        title: const Text('Name this passkey'),
        content: TextField(
          controller: controller,
          autofocus: true,
          decoration: const InputDecoration(hintText: 'e.g. This phone'),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(context),
            child: const Text('Cancel'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(context, controller.text.trim()),
            child: const Text('Save'),
          ),
        ],
      ),
    );
    return (name == null || name.isEmpty) ? 'Passkey' : name;
  }

  Future<void> _remove(WebAuthnCredential c) async {
    setState(() => _busyId = c.id);
    try {
      await widget.app.client.webauthnDeleteCredential(c.id);
      await _load();
    } on ApiException catch (e) {
      _showMessage(e.messageForUser());
    } finally {
      if (mounted) setState(() => _busyId = null);
    }
  }

  void _showMessage(String message) {
    if (!mounted) return;
    ScaffoldMessenger.of(
      context,
    ).showSnackBar(SnackBar(content: Text(message)));
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('Passkeys')),
      body: _loading
          ? const Center(child: CircularProgressIndicator())
          : RefreshIndicator(
              onRefresh: _load,
              child: ListView(
                padding: const EdgeInsets.all(12),
                children: [
                  if (_error != null) ErrorBanner(_error!, onRetry: _load),
                  Padding(
                    padding: const EdgeInsets.only(bottom: 12),
                    child: Text(
                      'Passkeys confirm critical approvals with a biometric or PIN instead of a single tap. '
                      'Without a passkey, approvals keep the existing flow.',
                      style: Theme.of(context).textTheme.bodySmall,
                    ),
                  ),
                  FilledButton.icon(
                    key: const Key('register-passkey'),
                    onPressed: _busyId == null ? _register : null,
                    icon: const Icon(Icons.add, size: 18),
                    label: Text(
                      _busyId == 'register' ? 'Registering…' : 'Register a passkey',
                    ),
                  ),
                  const SizedBox(height: 16),
                  if (_credentials.isEmpty && _error == null)
                    const Padding(
                      padding: EdgeInsets.only(top: 40),
                      child: Center(child: Text('No passkeys registered.')),
                    ),
                  for (final c in _credentials) _card(c),
                ],
              ),
            ),
    );
  }

  Widget _card(WebAuthnCredential c) {
    final busy = _busyId == c.id;
    return Card(
      key: Key('passkey-${c.id}'),
      margin: const EdgeInsets.only(bottom: 10),
      child: ListTile(
        leading: const Icon(Icons.fingerprint),
        title: Text(c.name.isEmpty ? 'Passkey' : c.name),
        subtitle: Text('Added ${shortTime(c.createdAt)}'),
        trailing: IconButton(
          key: Key('delete-passkey-${c.id}'),
          tooltip: 'Remove passkey',
          onPressed: busy ? null : () => _remove(c),
          icon: const Icon(Icons.delete_outline),
        ),
      ),
    );
  }
}

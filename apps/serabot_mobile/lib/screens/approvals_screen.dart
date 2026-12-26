import 'package:material_ui/material_ui.dart';
import 'package:local_auth/local_auth.dart';
import 'package:flutter/services.dart';

import '../api_client.dart';
import '../app_state.dart';
import '../computer_models.dart';
import '../governance_models.dart';
import '../models.dart';
import '../widgets.dart';
import 'computer_cards.dart';

/// Pending approvals & active standing grants (`GET/POST /v1/approvals*`,
/// `GET/DELETE /v1/standing-grants*`) — upgraded with risk badges & grants
/// management in `0.75.3`.
class ApprovalsScreen extends StatefulWidget {
  const ApprovalsScreen({super.key, required this.app});
  final AppState app;

  @override
  State<ApprovalsScreen> createState() => _ApprovalsScreenState();
}

class _ApprovalsScreenState extends State<ApprovalsScreen> {
  List<ApprovalItem> _items = const [];
  List<StandingGrant> _grants = const [];
  bool _loading = true;
  String? _error;
  String? _grantsError;
  String? _busyId;
  int _lastCount = -1;

  @override
  void initState() {
    super.initState();
    widget.app.addListener(_onApp);
    _load();
  }

  @override
  void dispose() {
    widget.app.removeListener(_onApp);
    super.dispose();
  }

  void _onApp() {
    if (widget.app.pendingApprovals != _lastCount) {
      _load();
    }
  }

  Future<void> _load() async {
    try {
      final items = await widget.app.client.approvals();
      List<StandingGrant> grants = _grants;
      String? grantsErr;
      try {
        grants = await widget.app.client.listStandingGrants();
      } on ApiException catch (e) {
        grantsErr = e.messageForUser();
      } catch (_) {
        // Older servers/mocks may not expose standing-grants yet.
      }
      if (!mounted) {
        return;
      }
      setState(() {
        _items = items;
        _grants = grants;
        _lastCount = items.length;
        _error = null;
        _grantsError = grantsErr;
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

  Future<void> _decide(ApprovalItem a, ApprovalDecision d) async {
    setState(() => _busyId = a.id);
    try {
      await widget.app.client.decideApproval(a.id, d);
      await widget.app.refreshApprovals();
      await _load();
    } on ApiException catch (e) {
      if (mounted) {
        setState(() => _error = e.messageForUser());
      }
    } finally {
      if (mounted) {
        setState(() => _busyId = null);
      }
    }
  }

  final LocalAuthentication _localAuth = LocalAuthentication();

  /// Confirm a Critical approval with a passkey (WebAuthn step-up, 0.75.6).
  ///
  /// The biometric prompt is the user-verification gate. The cryptographic
  /// assertion itself is produced by the platform passkey provider (Android
  /// Credential Manager / iOS ASAuthorization) over the `serabot/webauthn`
  /// method channel, because `local_auth` alone cannot sign a WebAuthn
  /// challenge. Members without a registered passkey never see this path.
  Future<void> _confirmWithPasskey(ApprovalItem a) async {
    setState(() => _busyId = a.id);
    try {
      final verified = await _localAuth.authenticate(
        localizedReason: 'Confirm this critical action with your passkey',
        options: const AuthenticationOptions(biometricOnly: true),
      );
      if (!verified) {
        if (mounted) {
          ScaffoldMessenger.of(context).showSnackBar(
            const SnackBar(content: Text('Passkey confirmation cancelled')),
          );
        }
        return;
      }
      final options = await widget.app.client
          .webauthnAssertOptions(approvalId: a.id);
      final assertion = await _platformAssertion(options);
      await widget.app.client.webauthnConfirmApproval(a.id, assertion);
      await widget.app.refreshApprovals();
      await _load();
    } on ApiException catch (e) {
      if (mounted) {
        setState(() => _error = e.messageForUser());
      }
    } on MissingPluginException {
      if (mounted) {
        setState(() => _error =
            'Passkey confirmation needs the platform passkey provider on this device');
      }
    } catch (e) {
      if (mounted) {
        setState(() => _error = 'Passkey confirmation failed: $e');
      }
    } finally {
      if (mounted) {
        setState(() => _busyId = null);
      }
    }
  }

  /// Produce a WebAuthn assertion through the platform passkey provider
  /// (Android Credential Manager / iOS ASAuthorization) over the
  /// `serabot/webauthn` channel.
  Future<Map<String, dynamic>> _platformAssertion(
    Map<String, dynamic> options,
  ) async {
    const channel = MethodChannel('serabot/webauthn');
    // The server wraps the ceremony options as {"options": ...}; the native
    // channel expects the inner object directly.
    final result = await channel.invokeMethod<Map<dynamic, dynamic>>(
      'getAssertion',
      {'options': options['options']},
    );
    if (result == null) {
      throw StateError('no assertion returned from the platform passkey provider');
    }
    return result.cast<String, dynamic>();
  }

  Future<void> _revokeGrant(StandingGrant g) async {
    setState(() => _busyId = g.id);
    try {
      await widget.app.client.revokeStandingGrant(g.id);
      await _load();
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) {
        setState(() => _busyId = null);
      }
    }
  }

  @override
  Widget build(BuildContext context) {
    final activeGrants = _grants.where((g) => g.revokedAt == null).toList();
    return DefaultTabController(
      length: 2,
      child: Scaffold(
        appBar: AppBar(
          title: const Text('Approvals'),
          bottom: TabBar(
            tabs: [
              Tab(
                text: _items.isEmpty ? 'Pending' : 'Pending (${_items.length})',
              ),
              Tab(
                text: activeGrants.isEmpty
                    ? 'Standing Grants'
                    : 'Grants (${activeGrants.length})',
              ),
            ],
          ),
        ),
        body: _loading
            ? const Center(child: CircularProgressIndicator())
            : TabBarView(
                children: [
                  RefreshIndicator(
                    onRefresh: _load,
                    child: ListView(
                      padding: const EdgeInsets.all(12),
                      children: [
                        if (_error != null) ErrorBanner(_error!, onRetry: _load),
                        if (_items.isEmpty && _error == null)
                          const Padding(
                            padding: EdgeInsets.only(top: 120),
                            child: Center(
                              child: Text('Nothing is waiting for you.'),
                            ),
                          ),
                        for (final a in _items) _card(context, a),
                      ],
                    ),
                  ),
                  RefreshIndicator(
                    onRefresh: _load,
                    child: ListView(
                      padding: const EdgeInsets.all(12),
                      children: [
                        if (_grantsError != null)
                          ErrorBanner(_grantsError!, onRetry: _load),
                        if (activeGrants.isEmpty && _grantsError == null)
                          const Padding(
                            padding: EdgeInsets.only(top: 120),
                            child: Center(
                              child: Text(
                                'No active standing grants.',
                              ),
                            ),
                          ),
                        for (final g in activeGrants) _grantCard(context, g),
                      ],
                    ),
                  ),
                ],
              ),
      ),
    );
  }

  Widget _riskBadge(BuildContext context, String? tier) {
    final scheme = Theme.of(context).colorScheme;
    final clean = (tier ?? 'standard').toLowerCase();
    final (String label, Color bg, Color fg) = switch (clean) {
      'critical' => (
          'Critical',
          scheme.errorContainer,
          scheme.onErrorContainer,
        ),
      'elevated' => (
          'Elevated',
          scheme.tertiaryContainer,
          scheme.onTertiaryContainer,
        ),
      _ => (
          'Standard',
          scheme.surfaceContainerHighest,
          scheme.onSurfaceVariant,
        ),
    };
    return Container(
      key: Key('risk-pill-$clean'),
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 2),
      decoration: BoxDecoration(
        color: bg,
        borderRadius: BorderRadius.circular(8),
      ),
      child: Text(
        label,
        style: Theme.of(context).textTheme.labelSmall?.copyWith(
              color: fg,
              fontWeight: FontWeight.w700,
            ),
      ),
    );
  }

  Widget _card(BuildContext context, ApprovalItem a) {
    final busy = _busyId == a.id;
    final parts = splitApprovalSummary(a.summary, headline: a.headline);
    return Card(
      key: Key('approval-${a.id}'),
      margin: const EdgeInsets.only(bottom: 10),
      child: Padding(
        padding: const EdgeInsets.all(14),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(children: [
              const Icon(Icons.gavel, size: 18),
              const SizedBox(width: 8),
              Expanded(
                child: Text(
                  approvalToolLabel(a.tool),
                  style: Theme.of(context).textTheme.titleSmall,
                ),
              ),
              _riskBadge(context, approvalTier(a)),
            ]),
            const SizedBox(height: 6),
            Text(parts.headline),
            if (a.tool == pcActTool) PcActionDetails(a),
            if (parts.payload != null) ...[
              const SizedBox(height: 4),
              ExpansionTile(
                tilePadding: EdgeInsets.zero,
                childrenPadding: const EdgeInsets.only(bottom: 6),
                dense: true,
                title: Text(
                  'Technical details',
                  style: Theme.of(context).textTheme.labelMedium,
                ),
                children: [
                  Align(
                    alignment: Alignment.centerLeft,
                    child: SelectableText(
                      parts.payload!,
                      style: Theme.of(context).textTheme.bodySmall?.copyWith(
                            fontFamily: 'monospace',
                          ),
                    ),
                  ),
                ],
              ),
            ],
            const SizedBox(height: 4),
            Text(
              'Expires ${shortTime(a.expiresAt)}',
              style: Theme.of(context).textTheme.bodySmall,
            ),
            const SizedBox(height: 8),
            Wrap(spacing: 8, children: [
              if (a.webauthnRequired)
                FilledButton.icon(
                  key: Key('confirm-passkey-${a.id}'),
                  onPressed: busy ? null : () => _confirmWithPasskey(a),
                  icon: const Icon(Icons.fingerprint, size: 18),
                  label: const Text('Confirm with passkey'),
                )
              else ...[
                FilledButton(
                  onPressed:
                      busy ? null : () => _decide(a, ApprovalDecision.once),
                  child: const Text('Approve once'),
                ),
                if (offersAlwaysAllow(a))
                  OutlinedButton(
                    onPressed: busy
                        ? null
                        : () => _decide(a, ApprovalDecision.always),
                    child: const Text('Always allow'),
                  ),
              ],
              TextButton(
                onPressed: busy ? null : () => _decide(a, ApprovalDecision.deny),
                child: const Text('Deny'),
              ),
            ]),
          ],
        ),
      ),
    );
  }

  Widget _grantCard(BuildContext context, StandingGrant g) {
    final busy = _busyId == g.id;
    final scheme = Theme.of(context).colorScheme;
    return Card(
      key: Key('grant-${g.id}'),
      margin: const EdgeInsets.only(bottom: 10),
      child: Padding(
        padding: const EdgeInsets.all(14),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Row(
              children: [
                const Icon(Icons.verified_user_outlined, size: 18),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    g.tool,
                    style: Theme.of(context).textTheme.titleSmall,
                  ),
                ),
                TextButton(
                  key: Key('revoke-grant-${g.id}'),
                  onPressed: busy ? null : () => _revokeGrant(g),
                  child: Text(
                    'Revoke',
                    style: TextStyle(color: scheme.error),
                  ),
                ),
              ],
            ),
            if (g.destination != null) Text('Destination: ${g.destination}'),
            Text(
              'Hash: ${g.canonicalHash.length > 16 ? g.canonicalHash.substring(0, 16) : g.canonicalHash} · ${shortTime(g.createdAt)}',
              style: Theme.of(context).textTheme.bodySmall,
            ),
          ],
        ),
      ),
    );
  }
}


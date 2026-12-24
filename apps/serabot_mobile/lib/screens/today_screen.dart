import 'package:material_ui/material_ui.dart';

import '../api_client.dart';
import '../app_state.dart';
import '../computer_models.dart';
import '../device.dart';
import '../governance_models.dart';
import '../models.dart';
import '../widgets.dart';
import 'approvals_screen.dart';
import 'audit_screen.dart';
import 'boundaries_screen.dart';
import 'chat_screen.dart';
import 'chats_screen.dart';
import 'computer_cards.dart';
import 'costs_screen.dart';
import 'evals_screen.dart';
import 'mail_screen.dart';
import 'memory_screen.dart';
import 'skill_proposals_screen.dart';
import 'tools_studio_screen.dart';
import 'usage_insights_screen.dart';
import 'workflows_screen.dart';

/// Today Command Center (`GET /v1/overview` + live `AppState`), mirroring
/// Desktop's `HomeView` (`ui_home.rs`).
class TodayScreen extends StatefulWidget {
  const TodayScreen({
    super.key,
    required this.app,
    this.device,
    this.onSelectTab,
  });

  final AppState app;
  final DeviceActions? device;
  final ValueChanged<int>? onSelectTab;

  @override
  State<TodayScreen> createState() => _TodayScreenState();
}

class _TodayScreenState extends State<TodayScreen> {
  OverviewSummary? _overview;
  bool _loading = true;
  bool _busy = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    _load();
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final ov = await widget.app.client.overview();
      if (!mounted) return;
      setState(() {
        _overview = ov;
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

  Future<void> _decide(ApprovalItem item, ApprovalDecision d) async {
    setState(() => _busy = true);
    try {
      await widget.app.client.decideApproval(item.id, d);
      await widget.app.refreshApprovals();
      await _load();
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _resumeRoutine(String name) async {
    setState(() => _busy = true);
    try {
      await widget.app.client.putRoutine(name, {'enabled': true});
      await _load();
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _toggleFreeze(bool freeze) async {
    setState(() => _busy = true);
    try {
      if (freeze) {
        await widget.app.client.freezeAutomation(
          reason: 'Emergency pause from Today',
        );
      } else {
        await widget.app.client.thawAutomation();
      }
      await _load();
    } on ApiException catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context)
            .showSnackBar(SnackBar(content: Text(e.messageForUser())));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Widget _approvalCard(BuildContext context, ApprovalItem appr) {
    final scheme = Theme.of(context).colorScheme;
    final text = Theme.of(context).textTheme;
    final parts = splitApprovalSummary(appr.summary, headline: appr.headline);
    return Card(
      key: Key('today-approval-${appr.id}'),
      margin: const EdgeInsets.only(bottom: 8),
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Wrap(
              spacing: 8,
              runSpacing: 4,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text(approvalToolLabel(appr.tool), style: text.titleSmall),
                if (approvalTier(appr) == 'critical')
                  Container(
                    padding: const EdgeInsets.symmetric(horizontal: 8),
                    decoration: BoxDecoration(
                      color: scheme.errorContainer,
                      borderRadius: BorderRadius.circular(8),
                    ),
                    child: Text(
                      'Critical',
                      style: text.labelSmall?.copyWith(
                        color: scheme.onErrorContainer,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                  ),
              ],
            ),
            const SizedBox(height: 4),
            Text(parts.headline),
            if (appr.tool == pcActTool) PcActionDetails(appr),
            const SizedBox(height: 8),
            OverflowBar(
              alignment: MainAxisAlignment.end,
              spacing: 8,
              children: [
                FilledButton.tonal(
                  onPressed: _busy
                      ? null
                      : () => _decide(appr, ApprovalDecision.once),
                  child: const Text('Allow'),
                ),
                TextButton(
                  onPressed: _busy
                      ? null
                      : () => _decide(appr, ApprovalDecision.deny),
                  child: const Text('Deny'),
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return ListenableBuilder(
      listenable: widget.app,
      builder: (context, _) {
        final ov = _overview;
        final approvals = widget.app.approvals;
        final recentChats = widget.app.conversations
            .where((c) => c.acceptsTurns)
            .take(5)
            .toList();
        return Scaffold(
          appBar: AppBar(
            title: const Text('Today'),
            actions: [
              if (ov != null)
                IconButton(
                  key: const Key('today-freeze-btn'),
                  tooltip:
                      ov.automationFrozen ? 'Resume Automation' : 'Freeze Automation',
                  onPressed: _busy ? null : () => _toggleFreeze(!ov.automationFrozen),
                  icon: Icon(
                    ov.automationFrozen
                        ? Icons.play_circle_outline
                        : Icons.pause_circle_outline,
                  ),
                ),
              IconButton(
                tooltip: 'Refresh',
                onPressed: _loading
                    ? null
                    : () {
                        widget.app.refreshComputer();
                        _load();
                      },
                icon: const Icon(Icons.refresh),
              ),
            ],
          ),
          body: RefreshIndicator(
            onRefresh: () async {
              await widget.app.refreshComputer();
              await widget.app.refreshApprovals();
              await _load();
            },
            child: ListView(
              padding: const EdgeInsets.all(10),
              children: [
                ComputerSessionCard(app: widget.app),
                if (_error != null) ...[
                  ErrorBanner(_error!, onRetry: _load),
                  const SizedBox(height: 8),
                ],
                if (ov?.automationFrozen ?? false) ...[
                  Card(
                    key: const Key('today-freeze-banner'),
                    color: scheme.errorContainer,
                    margin: const EdgeInsets.only(bottom: 8),
                    child: Padding(
                      padding: const EdgeInsets.all(10),
                      child: Row(
                        children: [
                          Icon(
                            Icons.shield_outlined,
                            color: scheme.onErrorContainer,
                          ),
                          const SizedBox(width: 10),
                          Expanded(
                            child: Column(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              children: [
                                Text(
                                  'Automation Frozen',
                                  style: Theme.of(context)
                                      .textTheme
                                      .titleSmall
                                      ?.copyWith(color: scheme.onErrorContainer),
                                ),
                                Text(
                                  ov?.automationFreezeReason ??
                                      'Scheduled routines are paused.',
                                  style: Theme.of(context)
                                      .textTheme
                                      .bodySmall
                                      ?.copyWith(color: scheme.onErrorContainer),
                                ),
                              ],
                            ),
                          ),
                          FilledButton(
                            key: const Key('today-resume-freeze-btn'),
                            onPressed:
                                _busy ? null : () => _toggleFreeze(false),
                            child: const Text('Resume'),
                          ),
                        ],
                      ),
                    ),
                  ),
                ],
                Wrap(
                  spacing: 8,
                  runSpacing: 6,
                  children: [
                    _StatTile(
                      key: const Key('today-tile-approvals'),
                      label: 'Pending approvals',
                      value: '${ov?.pendingApprovals ?? approvals.length}',
                      attention: approvals.isNotEmpty ||
                          (ov?.pendingApprovals ?? 0) > 0,
                      onTap: () => Navigator.of(context).push(
                        MaterialPageRoute<void>(
                          builder: (_) => ApprovalsScreen(app: widget.app),
                        ),
                      ),
                    ),
                    _StatTile(
                      key: const Key('today-tile-paused'),
                      label: 'Paused routines',
                      value: '${ov?.pausedRoutines.length ?? 0}',
                      attention: ov != null && ov.pausedRoutines.isNotEmpty,
                      onTap: () => Navigator.of(context).push(
                        MaterialPageRoute<void>(
                          builder: (_) => WorkflowsScreen(app: widget.app),
                        ),
                      ),
                    ),
                    _StatTile(
                      key: const Key('today-tile-proposals'),
                      label: 'Proposed skills',
                      value: '${ov?.pendingSkillProposals ?? 0}',
                      attention: (ov?.pendingSkillProposals ?? 0) > 0,
                      onTap: () => Navigator.of(context).push(
                        MaterialPageRoute<void>(
                          builder: (_) =>
                              SkillProposalsScreen(app: widget.app),
                        ),
                      ),
                    ),
                    _StatTile(
                      key: const Key('today-tile-boundaries'),
                      label: 'Action boundaries',
                      value: '${ov?.activeBoundaries ?? 0}',
                      subtitle: ov == null ? null : '${ov.boundaryHits} hits',
                      onTap: () => Navigator.of(context).push(
                        MaterialPageRoute<void>(
                          builder: (_) => BoundariesScreen(app: widget.app),
                        ),
                      ),
                    ),
                    _StatTile(
                      key: const Key('today-tile-memory-reviews'),
                      label: 'Memory review',
                      value: '${ov?.pendingMemoryReviews ?? 0}',
                      attention: (ov?.pendingMemoryReviews ?? 0) > 0,
                      onTap: () => Navigator.of(context).push(
                        MaterialPageRoute<void>(
                          builder: (_) => MemoryScreen(
                            app: widget.app,
                            initialTab: 1,
                          ),
                        ),
                      ),
                    ),
                    _StatTile(
                      key: const Key('today-tile-evals'),
                      label: 'Guardrail evals',
                      value: '${ov?.evalFailingCount ?? 0}',
                      attention: (ov?.evalFailingCount ?? 0) > 0,
                      subtitle: (ov?.evalFailingCount ?? 0) == 0
                          ? 'Healthy'
                          : 'Failing tests',
                      onTap: () => Navigator.of(context).push(
                        MaterialPageRoute<void>(
                          builder: (_) => EvalsScreen(app: widget.app),
                        ),
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 8),
                Wrap(
                  spacing: 6,
                  runSpacing: 4,
                  children: [
                    ActionChip(
                      avatar: const Icon(Icons.build_outlined, size: 16),
                      label: const Text('Tools Studio'),
                      onPressed: () => Navigator.of(context).push(
                        MaterialPageRoute<void>(
                          builder: (_) => ToolsStudioScreen(app: widget.app),
                        ),
                      ),
                    ),
                    ActionChip(
                      avatar: const Icon(Icons.psychology_outlined, size: 16),
                      label: const Text('Memory Hub'),
                      onPressed: () => Navigator.of(context).push(
                        MaterialPageRoute<void>(
                          builder: (_) => MemoryScreen(app: widget.app),
                        ),
                      ),
                    ),
                    ActionChip(
                      avatar: const Icon(Icons.receipt_long_outlined, size: 16),
                      label: const Text('Audit CSV'),
                      onPressed: () => Navigator.of(context).push(
                        MaterialPageRoute<void>(
                          builder: (_) => AuditScreen(
                            app: widget.app,
                            device: widget.device,
                          ),
                        ),
                      ),
                    ),
                    ActionChip(
                      avatar: const Icon(Icons.mail_outlined, size: 16),
                      label: const Text('Mail'),
                      onPressed: () => Navigator.of(context).push(
                        MaterialPageRoute<void>(
                          builder: (_) => MailScreen(app: widget.app),
                        ),
                      ),
                    ),
                    ActionChip(
                      avatar: const Icon(Icons.insights_outlined, size: 16),
                      label: const Text('Insights'),
                      onPressed: () => Navigator.of(context).push(
                        MaterialPageRoute<void>(
                          builder: (_) =>
                              UsageInsightsScreen(app: widget.app),
                        ),
                      ),
                    ),
                    ActionChip(
                      avatar: const Icon(Icons.payments_outlined, size: 16),
                      label: const Text('Costs'),
                      onPressed: () => Navigator.of(context).push(
                        MaterialPageRoute<void>(
                          builder: (_) => CostsScreen(app: widget.app),
                        ),
                      ),
                    ),
                  ],
                ),
                if (ov != null && ov.pausedRoutines.isNotEmpty) ...[
                  const SizedBox(height: 8),
                  Card(
                    color: scheme.errorContainer.withValues(alpha: 0.4),
                    child: Padding(
                      padding: const EdgeInsets.all(10),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(
                            'Auto-paused routines',
                            style: Theme.of(context).textTheme.titleSmall,
                          ),
                          const SizedBox(height: 6),
                          for (final pr in ov.pausedRoutines)
                            Padding(
                              padding: const EdgeInsets.only(bottom: 6),
                              child: Row(
                                children: [
                                  Expanded(
                                    child: Text(
                                      '${pr.name} (${pr.consecutiveFailures} failures): ${pr.pausedReason ?? ""}',
                                      style: Theme.of(context)
                                          .textTheme
                                          .bodySmall,
                                    ),
                                  ),
                                  const SizedBox(width: 8),
                                  FilledButton.tonal(
                                    onPressed: _busy
                                        ? null
                                        : () => _resumeRoutine(pr.name),
                                    child: const Text('Reset & Resume'),
                                  ),
                                ],
                              ),
                            ),
                        ],
                      ),
                    ),
                  ),
                ],
                const SizedBox(height: 14),
                Text(
                  'Pending Approvals',
                  style: Theme.of(context).textTheme.titleMedium,
                ),
                const SizedBox(height: 6),
                if (approvals.isEmpty)
                  Text(
                    'All clear — no pending actions require approval.',
                    style: Theme.of(context).textTheme.bodySmall,
                  )
                else
                  for (final appr in approvals.take(4))
                    _approvalCard(context, appr),
                const SizedBox(height: 14),
                Text(
                  'Recent Conversations',
                  style: Theme.of(context).textTheme.titleMedium,
                ),
                const SizedBox(height: 6),
                if (recentChats.isEmpty)
                  Text(
                    'Start a new chat from Chats.',
                    style: Theme.of(context).textTheme.bodySmall,
                  )
                else
                  for (final c in recentChats)
                    Card(
                      margin: const EdgeInsets.only(bottom: 6),
                      child: ListTile(
                        leading: const Icon(Icons.chat_bubble_outline),
                        title: Text(
                          smartConversationTitle(c),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                        trailing: const Icon(Icons.chevron_right),
                        onTap: () => Navigator.of(context).push(
                          MaterialPageRoute<void>(
                            builder: (_) => ChatScreen(
                              app: widget.app,
                              conversation: c,
                              device: widget.device ?? PlatformDeviceActions(),
                            ),
                          ),
                        ),
                      ),
                    ),
              ],
            ),
          ),
        );
      },
    );
  }
}

class _StatTile extends StatelessWidget {
  const _StatTile({
    super.key,
    required this.label,
    required this.value,
    required this.onTap,
    this.subtitle,
    this.attention = false,
  });

  final String label;
  final String value;
  final String? subtitle;
  final bool attention;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return SizedBox(
      width: 162,
      child: Card(
        margin: EdgeInsets.zero,
        color: attention
            ? scheme.tertiaryContainer.withValues(alpha: 0.55)
            : scheme.surfaceContainerLow,
        child: InkWell(
          borderRadius: BorderRadius.circular(12),
          onTap: onTap,
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(label, style: Theme.of(context).textTheme.labelMedium),
                const SizedBox(height: 2),
                Text(value, style: Theme.of(context).textTheme.titleLarge),
                if (subtitle != null)
                  Text(
                    subtitle!,
                    style: Theme.of(context).textTheme.labelSmall,
                  ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

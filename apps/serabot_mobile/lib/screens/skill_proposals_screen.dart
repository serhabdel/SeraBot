import 'package:material_ui/material_ui.dart';

import '../api_client.dart';
import '../app_state.dart';
import '../governance_models.dart';
import '../widgets.dart';

/// Teach-a-Task / Learning Queue (`GET /v1/skills/proposals`,
/// `POST /v1/skills/proposals/{id}/approve`, `.../reject`),
/// aligned with Desktop Settings > Tools > Proposed Skills.
class SkillProposalsScreen extends StatefulWidget {
  const SkillProposalsScreen({super.key, required this.app});
  final AppState app;

  @override
  State<SkillProposalsScreen> createState() => _SkillProposalsScreenState();
}

class _SkillProposalsScreenState extends State<SkillProposalsScreen> {
  String _status = 'pending';
  List<SkillProposal> _items = const [];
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
      final rows =
          await widget.app.client.listSkillProposals(status: _status);
      if (!mounted) return;
      setState(() {
        _items = rows;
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

  Future<void> _approve(
    SkillProposal prop, {
    String? description,
    String? body,
  }) async {
    setState(() => _busy = true);
    try {
      await widget.app.client.approveSkillProposal(
        prop.id,
        description: description,
        body: body,
      );
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text('Published user skill "${prop.slug}".')),
        );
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

  Future<void> _editAndApprove(SkillProposal prop) async {
    final result = await showDialog<({String description, String body})>(
      context: context,
      builder: (_) => _EditProposalDialog(prop: prop),
    );
    if (result != null && mounted) {
      await _approve(
        prop,
        description: result.description,
        body: result.body,
      );
    }
  }

  Future<void> _reject(SkillProposal prop) async {
    setState(() => _busy = true);
    try {
      await widget.app.client.rejectSkillProposal(prop.id);
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          const SnackBar(content: Text('Proposal dismissed.')),
        );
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

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    return Scaffold(
      appBar: AppBar(
        title: const Text('Proposed Skills'),
        actions: [
          IconButton(
            tooltip: 'Refresh',
            onPressed: _loading || _busy ? null : _load,
            icon: const Icon(Icons.refresh),
          ),
        ],
      ),
      body: RefreshIndicator(
        onRefresh: _load,
        child: ListView(
          padding: const EdgeInsets.all(12),
          children: [
            SegmentedButton<String>(
              segments: const [
                ButtonSegment(value: 'pending', label: Text('Pending')),
                ButtonSegment(value: 'approved', label: Text('Approved')),
                ButtonSegment(value: 'rejected', label: Text('Dismissed')),
              ],
              selected: {_status},
              onSelectionChanged: (s) {
                setState(() => _status = s.first);
                _load();
              },
            ),
            const SizedBox(height: 12),
            if (_error != null) ...[
              ErrorBanner(_error!, onRetry: _load),
              const SizedBox(height: 12),
            ],
            if (_loading)
              const Padding(
                padding: EdgeInsets.only(top: 64),
                child: Center(child: CircularProgressIndicator()),
              )
            else if (_items.isEmpty && _error == null)
              Padding(
                padding: const EdgeInsets.only(top: 64),
                child: Center(
                  child: Text(
                    _status == 'pending'
                        ? 'No pending skill proposals. Bots stage drafts with skill_propose after completing multi-step tasks.'
                        : 'No $_status skill proposals.',
                    textAlign: TextAlign.center,
                  ),
                ),
              )
            else
              for (final prop in _items)
                Card(
                  key: Key('proposal-${prop.id}'),
                  margin: const EdgeInsets.only(bottom: 10),
                  child: Padding(
                    padding: const EdgeInsets.all(14),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Row(
                          children: [
                            Container(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 8,
                                vertical: 3,
                              ),
                              decoration: BoxDecoration(
                                color: scheme.primaryContainer,
                                borderRadius: BorderRadius.circular(8),
                              ),
                              child: Text(
                                prop.slug,
                                style: Theme.of(context)
                                    .textTheme
                                    .labelSmall
                                    ?.copyWith(fontFamily: 'monospace'),
                              ),
                            ),
                            const SizedBox(width: 8),
                            Expanded(
                              child: Text(
                                prop.name,
                                style: Theme.of(context).textTheme.titleSmall,
                                overflow: TextOverflow.ellipsis,
                              ),
                            ),
                            if (prop.sourceBot != null)
                              Text(
                                'from ${prop.sourceBot}',
                                style: Theme.of(context).textTheme.labelSmall,
                              ),
                          ],
                        ),
                        if (prop.description.isNotEmpty) ...[
                          const SizedBox(height: 6),
                          Text(prop.description),
                        ],
                        if (prop.rationale.isNotEmpty) ...[
                          const SizedBox(height: 4),
                          Text(
                            'Why: ${prop.rationale}',
                            style: Theme.of(context).textTheme.bodySmall,
                          ),
                        ],
                        if (prop.body.isNotEmpty)
                          ExpansionTile(
                            tilePadding: EdgeInsets.zero,
                            dense: true,
                            title: const Text('Preview SKILL.md body'),
                            children: [
                              Align(
                                alignment: Alignment.centerLeft,
                                child: SelectableText(
                                  prop.body,
                                  style: Theme.of(context)
                                      .textTheme
                                      .bodySmall
                                      ?.copyWith(fontFamily: 'monospace'),
                                ),
                              ),
                            ],
                          ),
                        const SizedBox(height: 4),
                        Text(
                          'Proposed ${shortTime(prop.createdAt)}',
                          style: Theme.of(context).textTheme.labelSmall,
                        ),
                        if (prop.status == 'pending') ...[
                          const SizedBox(height: 10),
                          Wrap(
                            spacing: 8,
                            runSpacing: 6,
                            children: [
                              FilledButton(
                                key: Key('proposal-approve-${prop.id}'),
                                onPressed: _busy ? null : () => _approve(prop),
                                child: const Text('Approve & Publish'),
                              ),
                              OutlinedButton(
                                key: Key('proposal-edit-${prop.id}'),
                                onPressed:
                                    _busy ? null : () => _editAndApprove(prop),
                                child: const Text('Edit'),
                              ),
                              TextButton(
                                key: Key('proposal-reject-${prop.id}'),
                                onPressed: _busy ? null : () => _reject(prop),
                                child: const Text('Dismiss'),
                              ),
                            ],
                          ),
                        ],
                      ],
                    ),
                  ),
                ),
          ],
        ),
      ),
    );
  }
}

class _EditProposalDialog extends StatefulWidget {
  const _EditProposalDialog({required this.prop});
  final SkillProposal prop;

  @override
  State<_EditProposalDialog> createState() => _EditProposalDialogState();
}

class _EditProposalDialogState extends State<_EditProposalDialog> {
  late final TextEditingController _desc;
  late final TextEditingController _body;

  @override
  void initState() {
    super.initState();
    _desc = TextEditingController(text: widget.prop.description);
    _body = TextEditingController(text: widget.prop.body);
  }

  @override
  void dispose() {
    _desc.dispose();
    _body.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: Text('Edit & publish ${widget.prop.slug}'),
      content: SingleChildScrollView(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            TextField(
              key: const Key('proposal-edit-description'),
              controller: _desc,
              decoration: const InputDecoration(labelText: 'Description'),
            ),
            const SizedBox(height: 8),
            TextField(
              key: const Key('proposal-edit-body'),
              controller: _body,
              minLines: 5,
              maxLines: 12,
              decoration: const InputDecoration(
                labelText: 'SKILL.md Instructions',
                alignLabelWithHint: true,
              ),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: const Text('Cancel'),
        ),
        FilledButton(
          key: const Key('proposal-save-approve-btn'),
          onPressed: () => Navigator.pop(
            context,
            (description: _desc.text, body: _body.text),
          ),
          child: const Text('Save & Publish'),
        ),
      ],
    );
  }
}

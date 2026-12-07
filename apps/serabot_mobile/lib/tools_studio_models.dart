// Data models for Custom Tools Studio, Managed Python Workspace, and Custom
// Remote HTTPS MCP Servers (server `0.75.0`, mobile parity `0.75.2`).

class CustomTool {
  const CustomTool({
    required this.slug,
    required this.name,
    this.description = '',
    required this.kind,
    this.config = const <String, dynamic>{},
    this.parametersSchema = const <String, dynamic>{},
    this.readOnly = false,
    this.enabled = true,
    this.createdAt = '',
    this.updatedAt = '',
  });

  factory CustomTool.fromJson(Map<String, dynamic> json) {
    final cfgRaw = json['config'];
    final schemaRaw = json['parameters_schema'];
    return CustomTool(
      slug: json['slug']?.toString() ?? '',
      name: json['name']?.toString() ?? '',
      description: json['description']?.toString() ?? '',
      kind: json['kind']?.toString() ?? 'python',
      config: cfgRaw is Map<String, dynamic>
          ? Map<String, dynamic>.from(cfgRaw)
          : const <String, dynamic>{},
      parametersSchema: schemaRaw is Map<String, dynamic>
          ? Map<String, dynamic>.from(schemaRaw)
          : const <String, dynamic>{},
      readOnly: json['read_only'] as bool? ?? false,
      enabled: json['enabled'] as bool? ?? true,
      createdAt: json['created_at']?.toString() ?? '',
      updatedAt: json['updated_at']?.toString() ?? '',
    );
  }

  final String slug;
  final String name;
  final String description;
  final String kind;
  final Map<String, dynamic> config;
  final Map<String, dynamic> parametersSchema;
  final bool readOnly;
  final bool enabled;
  final String createdAt;
  final String updatedAt;

  Map<String, dynamic> toUpsertBody() => {
        'name': name,
        'description': description,
        'kind': kind,
        'config': config,
        'parameters_schema': parametersSchema,
        'read_only': readOnly,
        'enabled': enabled,
      };
}

class CustomToolTestResult {
  const CustomToolTestResult({
    this.content = '',
    this.data,
    this.artifactHash,
    this.filename,
  });

  factory CustomToolTestResult.fromJson(Map<String, dynamic> json) {
    return CustomToolTestResult(
      content: json['content']?.toString() ?? '',
      data: json['data'],
      artifactHash: json['artifact_hash']?.toString(),
      filename: json['filename']?.toString(),
    );
  }

  final String content;
  final Object? data;
  final String? artifactHash;
  final String? filename;
}

class PythonWorkspaceStatus {
  const PythonWorkspaceStatus({
    this.enabled = false,
    this.ready = false,
    this.installing = false,
    this.error,
    this.pythonVersion,
    this.allowDynamicPackages = false,
    this.wheelOnly = true,
    this.blockNetwork = true,
    this.defaultPackages = const [],
    this.extraPackages = const [],
  });

  factory PythonWorkspaceStatus.fromJson(Map<String, dynamic> json) {
    List<String> strs(Object? raw) =>
        raw is List ? raw.whereType<String>().toList() : const <String>[];
    final err = json['error']?.toString().trim();
    final ver = json['python_version']?.toString().trim();
    return PythonWorkspaceStatus(
      enabled: json['enabled'] as bool? ?? false,
      ready: json['ready'] as bool? ?? false,
      installing: json['installing'] as bool? ?? false,
      error: err != null && err.isNotEmpty ? err : null,
      pythonVersion: ver != null && ver.isNotEmpty ? ver : null,
      allowDynamicPackages: json['allow_dynamic_packages'] as bool? ?? false,
      wheelOnly: json['wheel_only'] as bool? ?? true,
      blockNetwork: json['block_network'] as bool? ?? true,
      defaultPackages: strs(json['default_packages']),
      extraPackages: strs(json['extra_packages']),
    );
  }

  final bool enabled;
  final bool ready;
  final bool installing;
  final String? error;
  final String? pythonVersion;
  final bool allowDynamicPackages;
  final bool wheelOnly;
  final bool blockNetwork;
  final List<String> defaultPackages;
  final List<String> extraPackages;
}

class CustomMcpServer {
  const CustomMcpServer({
    required this.slug,
    required this.name,
    this.description = '',
    required this.url,
    this.authHeader = 'Authorization',
    this.authScheme = 'Bearer',
    this.hasApiKey = false,
    this.enabled = true,
    this.createdAt = '',
    this.updatedAt = '',
  });

  factory CustomMcpServer.fromJson(Map<String, dynamic> json) {
    return CustomMcpServer(
      slug: json['slug']?.toString() ?? '',
      name: json['name']?.toString() ?? '',
      description: json['description']?.toString() ?? '',
      url: json['url']?.toString() ?? '',
      authHeader: json['auth_header']?.toString() ?? 'Authorization',
      authScheme: json['auth_scheme']?.toString() ?? 'Bearer',
      hasApiKey: json['has_api_key'] as bool? ?? false,
      enabled: json['enabled'] as bool? ?? true,
      createdAt: json['created_at']?.toString() ?? '',
      updatedAt: json['updated_at']?.toString() ?? '',
    );
  }

  final String slug;
  final String name;
  final String description;
  final String url;
  final String authHeader;
  final String authScheme;
  final bool hasApiKey;
  final bool enabled;
  final String createdAt;
  final String updatedAt;
}

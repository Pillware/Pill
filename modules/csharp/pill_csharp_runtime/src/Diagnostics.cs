using System;

namespace TracyLive;

/// <summary>Managed logging routed into the engine's tracing pipeline.</summary>
public static class Log
{
    public static void Trace(string message, string target = "csharp") => Engine.Log(0, target, message);
    public static void Debug(string message, string target = "csharp") => Engine.Log(1, target, message);
    public static void Info(string message, string target = "csharp") => Engine.Log(2, target, message);
    public static void Warn(string message, string target = "csharp") => Engine.Log(3, target, message);
    public static void Error(string message, string target = "csharp") => Engine.Log(4, target, message);
}

/// <summary>Managed dynamic profiling scopes.</summary>
public static class Profiler
{
    /// <summary>
    /// The scope names this process has interned, by name. A name is encoded and
    /// sent across the ABI the first time it is used, and every later scope for
    /// the same name opens by its id.
    /// </summary>
    private static readonly System.Collections.Concurrent.ConcurrentDictionary<string, uint>
        ScopeNames = new(StringComparer.Ordinal);

    /// <summary>
    /// The most names this process remembers. A game whose scope names are
    /// dynamic (one per entity, say) stops growing the cache here and pays the
    /// per-scope encode instead.
    /// </summary>
    private const int ScopeNameCacheLimit = 1024;

    /// <summary>
    /// Opens a scope that closes when the returned guard is disposed, or when
    /// the managed invocation that opened it returns - whichever comes first,
    /// so a leaked guard cannot outlive its system.
    /// </summary>
    public static IDisposable Scope(string name)
    {
        if (ScopeNames.TryGetValue(name, out uint nameId))
            return new ScopeGuard(Engine.BeginScopeNamed(nameId));
        if (ScopeNames.Count >= ScopeNameCacheLimit)
            return new ScopeGuard(Engine.BeginScope(name));
        nameId = Engine.InternScopeName(name);
        ScopeNames.TryAdd(name, nameId);
        return new ScopeGuard(Engine.BeginScopeNamed(nameId));
    }

    /// <summary>Record one histogram sample under a managed metric name.</summary>
    public static void RecordHistogram(string name, double value, string? channel = null)
        => Engine.RecordHistogram(name, channel, value);

    /// <summary>Set a gauge under a managed metric name.</summary>
    public static void SetGauge(string name, double value, string? channel = null)
        => Engine.SetGauge(name, channel, value);

    private sealed class ScopeGuard : IDisposable
    {
        private ulong _token;
        internal ScopeGuard(ulong token) => _token = token;
        public void Dispose()
        {
            if (_token == 0)
                return;
            Engine.EndScope(_token);
            _token = 0;
        }
    }
}

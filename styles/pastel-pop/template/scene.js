(() => { const boot = () => { if (window.FxEngine) window.FxEngine.boot(); }; if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', boot); else boot(); })();

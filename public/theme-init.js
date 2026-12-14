/* global window, document */
/* 首屏同步初始化主题与密度，防止柔暗护眼模式冷启动白屏闪烁 */
(function () {
  try {
    var root = document.documentElement;
    var rawTheme = window.localStorage.getItem('tkup.appearance.theme');
    var pref = rawTheme === 'light' || rawTheme === 'dark' || rawTheme === 'system' ? rawTheme : 'light';
    var effective = pref;
    if (pref === 'system') {
      var prefersDark = false;
      try {
        if (typeof window.matchMedia === 'function') {
          var mql = window.matchMedia('(prefers-color-scheme: dark)');
          prefersDark = Boolean(mql && mql.matches);
        }
      } catch {
        prefersDark = false;
      }
      effective = prefersDark ? 'dark' : 'light';
    }
    var rawDensity = window.localStorage.getItem('tkup.appearance.density');
    var density = rawDensity === 'compact' ? 'compact' : 'comfortable';
    root.dataset.theme = effective;
    root.dataset.density = density;
    root.classList.toggle('dark', effective === 'dark');
    root.style.colorScheme = effective;
  } catch {
    // 忽略受限环境存储异常
  }
})();

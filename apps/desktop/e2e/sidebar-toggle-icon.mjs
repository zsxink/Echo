export async function assertSidebarToggleIcon({ assert, expanded }) {
  const expectedClass = expanded ? "sidebar-open-icon" : "sidebar-closed-icon";
  const expectedLabel = expanded ? "收起侧边栏" : "展开侧边栏";
  await assert(
    `(() => {
      const toggle = document.querySelector('[data-testid="sidebar-toggle"]');
      const icons = [...toggle.querySelectorAll('svg')];
      const visibleIcons = icons.filter((icon) => {
        const style = getComputedStyle(icon);
        const rect = icon.getBoundingClientRect();
        return style.display !== 'none' && style.visibility !== 'hidden' && Number(style.opacity) > 0 && rect.width > 0 && rect.height > 0;
      });
      const buttonRect = toggle.getBoundingClientRect();
      const topbarRect = document.querySelector('[data-testid="workspace-topbar"]').getBoundingClientRect();
      const iconRect = visibleIcons[0]?.getBoundingClientRect();
      return toggle.getAttribute('aria-expanded') === '${expanded}' &&
        toggle.getAttribute('aria-label') === '${expectedLabel}' &&
        icons.length === 1 && visibleIcons.length === 1 &&
        visibleIcons[0].classList.contains('${expectedClass}') &&
        buttonRect.top >= topbarRect.top && buttonRect.bottom <= topbarRect.bottom &&
        iconRect && iconRect.left >= buttonRect.left && iconRect.right <= buttonRect.right &&
        iconRect.top >= buttonRect.top && iconRect.bottom <= buttonRect.bottom &&
        document.body.classList.contains('sidebar-open') === ${expanded} &&
        (${expanded} || document.activeElement === toggle);
    })()`,
    `3.5: ${expanded ? "open" : "closed"} sidebar toggle must render one matching icon inside the 52px topbar button`,
  );
}

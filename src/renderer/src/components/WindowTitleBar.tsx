export function WindowTitleBar() {
    return (
        <header
            data-testid="window-title-bar"
            className="window-title-bar flex shrink-0 border-b border-border bg-sidebar select-none"
        >
            <div className="window-title-bar-content flex min-w-0 flex-1 items-center">
                <span className="shrink-0 text-body font-semibold tracking-tight text-foreground">Jarvix</span>
            </div>
        </header>
    );
}

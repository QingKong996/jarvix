import {
    createContext,
    useContext,
    useEffect,
    useState,
    type ReactNode
} from "react";

export const CHART_SLOT = {
    context: 3,
    cache: 4,
    timing: 5
} as const;

const CHART_SLOT_COUNT = 6;
const REVEAL_INTERVAL_MS = 32;
const DEFAULT_VISIBLE_CHARTS = CHART_SLOT_COUNT;

const ChartRevealContext = createContext(DEFAULT_VISIBLE_CHARTS);

export function ChartRevealProvider({
    deferred,
    children
}: {
    deferred: boolean;
    children: ReactNode;
}) {
    const [visibleCharts, setVisibleCharts] = useState(0);

    useEffect(() => {
        if (deferred) {
            setVisibleCharts(0);
            return;
        }
        let next = 1;
        let timeout = window.setTimeout(function reveal() {
            setVisibleCharts(next);
            if (next < CHART_SLOT_COUNT) {
                next += 1;
                timeout = window.setTimeout(reveal, REVEAL_INTERVAL_MS);
            }
        }, 0);
        return () => window.clearTimeout(timeout);
    }, [deferred]);

    return (
        <ChartRevealContext.Provider value={visibleCharts}>
            {children}
        </ChartRevealContext.Provider>
    );
}

export function useChartVisible(slot: number): boolean {
    return useContext(ChartRevealContext) > slot;
}

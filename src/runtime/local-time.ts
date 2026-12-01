export function localTimeSnapshot() {
    const now = new Date();
    const utcOffset = formatUtcOffset(now);
    return {
        localTime: formatLocalIso(now, utcOffset),
        timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,
        utcOffset,
        epochMillis: now.getTime()
    };
}

function formatLocalIso(date: Date, utcOffset: string): string {
    return [
        `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`,
        `T${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}.${pad(date.getMilliseconds(), 3)}`,
        utcOffset
    ].join("");
}

function formatUtcOffset(date: Date): string {
    const offsetMinutes = -date.getTimezoneOffset();
    const sign = offsetMinutes < 0 ? "-" : "+";
    const absoluteOffset = Math.abs(offsetMinutes);
    return `${sign}${pad(Math.floor(absoluteOffset / 60))}:${pad(absoluteOffset % 60)}`;
}

function pad(value: number, length = 2): string {
    return String(value).padStart(length, "0");
}

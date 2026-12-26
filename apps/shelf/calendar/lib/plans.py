"""Which plans fall on which day."""
import calendar
import datetime
import re
import unicodedata

WEEK = "月火水木金土日"
EACH = {"毎日": "day", "毎週": "week", "毎月": "month", "毎年": "year"}
TIME = re.compile(r"(\d{1,2})(?::(\d{2})|時(?:(\d{1,2})分|(半))?)")


def written(text):
    """What a line such as 「毎週 10:30 会議」 plans, or None without a thing to do."""
    rest, each, at = text.replace("\u3000", " ").strip(), "", ""
    while rest:
        head, _, after = rest.partition(" ")
        time = TIME.fullmatch(unicodedata.normalize("NFKC", head))
        if not each and head in EACH:
            each = EACH[head]
        elif not at and time and int(time[1]) < 24 and int(time[2] or time[3] or 0) < 60:
            at = f"{int(time[1]):02}:{30 if time[4] else int(time[2] or time[3] or 0):02}"
        else:
            return {"each": each, "at": at, "what": rest}
        rest = after.strip()
    return None


def falls(plan, day):
    """Whether the plan is on that day. One for the 31st is on the last day of
    a shorter month."""
    first = datetime.date.fromisoformat(plan["on"])
    if day <= first or not plan["each"]:
        return day == first
    last = calendar.monthrange(day.year, day.month)[1]
    return {"day": True, "week": (day - first).days % 7 == 0, "month": day.day == min(first.day, last),
            "year": day.month == first.month and day.day == min(first.day, last)}[plan["each"]]


def of_day(plans, day):
    """Those of the day: first what has no time."""
    return sorted((plan for plan in plans if falls(plan, day)), key=lambda plan: plan["at"])


def color_for(plans, what, count):
    """Which of `count` colors a new plan gets: that of its name, or else the
    one that is used least."""
    used = [0] * count
    for plan in plans:
        if plan["what"] == what:
            return plan.get("color", 0)
        used[plan.get("color", 0) % count] += 1
    return used.index(min(used))


def ahead(plans, today, now, count, days=370):
    """The next `count`, each with its day, from the time `now` on."""
    found = []
    for later in range(days):
        day = today + datetime.timedelta(later)
        found += [(day, plan) for plan in of_day(plans, day) if later or not plan["at"] or plan["at"] >= now]
        if len(found) >= count:
            break
    return found[:count]


def shown_days(year, month):
    """The six weeks, from a Sunday on, in which the month lies."""
    first = datetime.date(year, month, 1)
    start = first.toordinal() - (first.weekday() + 1) % 7
    return [datetime.date.fromordinal(start + at) for at in range(42)]


def moved(day, months):
    """The same day some months on, or the last one there is."""
    year, month = divmod(day.year * 12 + day.month - 1 + months, 12)
    return datetime.date(year, month + 1, min(day.day, calendar.monthrange(year, month + 1)[1]))


def far(day, today):
    days = (day - today).days
    return {0: "今日", 1: "明日", 2: "あさって"}.get(days) or (f"{days} 日後" if days > 0 else f"{-days} 日前")


def short(text, room):
    """`text` in at most `room` half widths."""
    used = 0
    for at, letter in enumerate(text):
        used += 2 if unicodedata.east_asian_width(letter) in "FWA" else 1
        if used > room:
            return text[:max(at - 1, 0)] + "…"
    return text

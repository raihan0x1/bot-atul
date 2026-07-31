import logging
from collections import defaultdict
from dataclasses import dataclass
from datetime import datetime, time, timedelta
from zoneinfo import ZoneInfo

from aiogram import Bot
from aiogram.exceptions import TelegramAPIError

from bot_atul.db.repositories import Repository
from bot_atul.telegram.formatting import STATUS_ICONS, URGENCY_ICONS
from bot_atul.telegram.keyboards import (
    dashboard_actions,
    quiet_checkin_actions,
    reminder_actions,
)

LOGGER = logging.getLogger(__name__)


@dataclass(frozen=True)
class OpenTicketLine:
    number: int
    title: str
    urgency: str
    status: str
    age_days: int


@dataclass(frozen=True)
class PersonReminder:
    """Weekday touch for one teammate — work list or quiet check-in."""

    user_id: int
    greeting_name: str
    tickets: tuple[OpenTicketLine, ...]

    @property
    def is_quiet(self) -> bool:
        return not self.tickets


def next_reminder_run(
    now: datetime, timezone: ZoneInfo, reminder_time: time
) -> datetime:
    local = now.astimezone(timezone)
    candidate = datetime.combine(local.date(), reminder_time, timezone)
    if local >= candidate:
        candidate += timedelta(days=1)
    while candidate.weekday() >= 5:
        candidate += timedelta(days=1)
    return candidate


def _greeting_name(repository: Repository, user_id: int) -> str:
    user = repository.get_user(user_id)
    if user is None:
        return "there"
    if user.display_name:
        # "Raihan HD" / "Raihan (@x)" → first word feels natural in a DM.
        return user.display_name.split()[0].split("(")[0].strip() or "there"
    if user.username:
        return user.username
    return "there"


def _open_tickets_by_owner(
    repository: Repository,
) -> dict[int, list[OpenTicketLine]]:
    """Map owner_id → unfinished tickets (assignee, else reporter).

    Includes ``Fixed`` — still open until confirmed/closed — so morning DMs
    never claim "all clear" while a fix is waiting on confirmation.
    """
    rows = repository.connection.execute(
        """
        SELECT COALESCE(assignee_id, reporter_id) AS owner_id,
               number, title, urgency, status,
               CAST(
                   julianday(date('now')) - julianday(date(created_at)) AS INTEGER
               ) AS age_days
        FROM tickets
        WHERE status IN ('Open', 'In Progress', 'Fixed')
        ORDER BY owner_id, number
        """
    ).fetchall()
    grouped: dict[int, list[OpenTicketLine]] = defaultdict(list)
    for row in rows:
        grouped[int(row["owner_id"])].append(
            OpenTicketLine(
                number=int(row["number"]),
                title=str(row["title"]),
                urgency=str(row["urgency"]),
                status=str(row["status"]),
                age_days=int(row["age_days"] or 0),
            )
        )
    # Reporter must also see Fixed tickets they need to confirm, even when
    # someone else is the assignee.
    fixed_for_reporter = repository.connection.execute(
        """
        SELECT reporter_id AS owner_id, number, title, urgency, status,
               CAST(
                   julianday(date('now')) - julianday(date(created_at)) AS INTEGER
               ) AS age_days
        FROM tickets
        WHERE status = 'Fixed'
          AND assignee_id IS NOT NULL
          AND assignee_id != reporter_id
        ORDER BY reporter_id, number
        """
    ).fetchall()
    for row in fixed_for_reporter:
        owner_id = int(row["owner_id"])
        number = int(row["number"])
        if any(ticket.number == number for ticket in grouped[owner_id]):
            continue
        grouped[owner_id].append(
            OpenTicketLine(
                number=number,
                title=str(row["title"]),
                urgency=str(row["urgency"]),
                status=str(row["status"]),
                age_days=int(row["age_days"] or 0),
            )
        )
    return grouped


def list_person_reminders(repository: Repository) -> list[PersonReminder]:
    """Every enabled agent/admin — with their tickets or a quiet check-in."""
    open_by_owner = _open_tickets_by_owner(repository)
    reminders: list[PersonReminder] = []
    for user in repository.list_users(("admin", "agent")):
        tickets = open_by_owner.get(user.telegram_id, [])
        reminders.append(
            PersonReminder(
                user_id=user.telegram_id,
                greeting_name=_greeting_name(repository, user.telegram_id),
                tickets=tuple(tickets),
            )
        )
    return reminders


def build_personal_reminder(person: PersonReminder) -> str:
    if person.is_quiet:
        return build_quiet_checkin(person)
    open_count = sum(1 for ticket in person.tickets if ticket.status == "Open")
    progress_count = sum(
        1 for ticket in person.tickets if ticket.status == "In Progress"
    )
    fixed_count = sum(1 for ticket in person.tickets if ticket.status == "Fixed")
    lines = [
        f"Hi {person.greeting_name} 👋",
        "",
        "Friendly reminder — you still have open issues waiting on you:",
        "",
    ]
    for ticket in person.tickets:
        status_icon = STATUS_ICONS.get(ticket.status, "•")
        urgency_icon = URGENCY_ICONS.get(ticket.urgency, "•")
        age = "today" if ticket.age_days <= 0 else f"{ticket.age_days}d"
        status_label = (
            "Fixed · awaiting confirm"
            if ticket.status == "Fixed"
            else ticket.status
        )
        lines.append(
            f"{status_icon} #{ticket.number} · {ticket.title}\n"
            f"   {urgency_icon} {ticket.urgency} · {status_label} · {age}"
        )
    parts = [f"{open_count} open", f"{progress_count} in progress"]
    if fixed_count:
        parts.append(f"{fixed_count} awaiting confirm")
    lines.extend(
        [
            "",
            f"Total: {len(person.tickets)} ({' · '.join(parts)})",
            "",
            "Please check and update them when you can 🙏",
        ]
    )
    return "\n".join(lines)


def build_quiet_checkin(person: PersonReminder) -> str:
    return "\n".join(
        [
            f"Hi {person.greeting_name} 👋",
            "",
            "Nothing open on your plate right now…",
            "Any issue today? 😔",
            "",
            "Tap below if something’s blocking you, or if you’re all good.",
        ]
    )


def build_team_reminder(repository: Repository) -> str | None:
    people = list_person_reminders(repository)
    if not people:
        return None

    work = [person for person in people if not person.is_quiet]
    quiet = [person for person in people if person.is_quiet]
    # Unique tickets — Fixed can appear on both assignee and reporter lists.
    by_number: dict[int, OpenTicketLine] = {}
    for person in work:
        for ticket in person.tickets:
            by_number.setdefault(ticket.number, ticket)
    unique = list(by_number.values())
    total = len(unique)
    open_count = sum(1 for ticket in unique if ticket.status == "Open")
    progress_count = sum(1 for ticket in unique if ticket.status == "In Progress")
    fixed_count = sum(1 for ticket in unique if ticket.status == "Fixed")

    if total == 0:
        lines = [
            "☀️ Team check-in",
            "────────────────",
            "0 still open · all clear",
            f"Quiet check-ins sent: {len(quiet)}",
        ]
        return "\n".join(lines)

    oldest = max((ticket.age_days for ticket in unique), default=0)
    summary = f"{total} still open · {open_count} Open · {progress_count} In Progress"
    if fixed_count:
        summary += f" · {fixed_count} awaiting confirm"
    lines = [
        "⏰ Team issue reminder",
        "────────────────",
        summary,
        f"Oldest: {oldest} day(s)",
        "",
        "People with open issues:",
    ]
    for person in work:
        label = repository.user_label(person.user_id)
        lines.append(f"• {label} — {len(person.tickets)} ticket(s)")
    lines.extend(
        [
            "",
            "Personal work reminders were sent in private chat.",
        ]
    )
    if quiet:
        lines.append(f"Quiet check-ins also sent to {len(quiet)} teammate(s).")
    return "\n".join(lines)


def build_reminder(repository: Repository) -> str | None:
    """Backward-compatible team summary used by tests and callers."""
    return build_team_reminder(repository)


async def send_reminder(
    bot: Bot,
    repository: Repository,
    team_group_id: int,
    dashboard_topic_id: int,
) -> bool:
    people = list_person_reminders(repository)
    if not people:
        return False

    for person in people:
        text = build_personal_reminder(person)
        markup = quiet_checkin_actions() if person.is_quiet else reminder_actions()
        try:
            await bot.send_message(
                chat_id=person.user_id,
                text=text,
                reply_markup=markup,
            )
        except TelegramAPIError:
            LOGGER.exception(
                "Personal reminder failed for user %s", person.user_id
            )

    team_text = build_team_reminder(repository)
    if team_text is not None:
        try:
            await bot.send_message(
                chat_id=team_group_id,
                message_thread_id=dashboard_topic_id,
                text=team_text,
                reply_markup=dashboard_actions(),
            )
        except TelegramAPIError:
            LOGGER.exception("Team reminder delivery failed")
    return True


async def safe_send_reminder(
    bot: Bot,
    repository: Repository,
    team_group_id: int,
    dashboard_topic_id: int,
) -> None:
    try:
        await send_reminder(bot, repository, team_group_id, dashboard_topic_id)
    except TelegramAPIError:
        LOGGER.exception("Reminder delivery failed")

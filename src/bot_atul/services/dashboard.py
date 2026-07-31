import logging
from datetime import datetime, time, timedelta
from zoneinfo import ZoneInfo

from aiogram import Bot
from aiogram.exceptions import TelegramAPIError

from bot_atul.db.repositories import Repository
from bot_atul.services.topics import create_ticket_card
from bot_atul.telegram.keyboards import dashboard_actions

LOGGER = logging.getLogger(__name__)


def topic_link(group_id: int, topic_id: int, message_id: int | None = None) -> str:
    internal_id = str(abs(group_id)).removeprefix("100")
    suffix = f"/{message_id}" if message_id is not None else ""
    return f"https://t.me/c/{internal_id}/{topic_id}{suffix}"


def build_dashboard(
    repository: Repository,
    now: datetime,
    team_group_id: int,
    dashboard_topic_id: int,
) -> str:
    # Calendar age in the bot timezone — not raw UTC day fractions.
    local_date = now.astimezone(now.tzinfo).date().isoformat() if now.tzinfo else now.date().isoformat()
    rows = repository.connection.execute(
        """
        SELECT t.number, t.title, t.urgency, t.status, t.assignee_id,
               c.message_id AS dashboard_card_id,
               CAST(
                   julianday(?) - julianday(date(t.created_at)) AS INTEGER
               ) AS age_days
        FROM tickets t
        LEFT JOIN ticket_dashboard_cards c ON c.ticket_number = t.number
        WHERE t.status IN ('Open', 'In Progress', 'Fixed')
        ORDER BY CASE t.status
            WHEN 'Open' THEN 1 WHEN 'In Progress' THEN 2 ELSE 3 END,
            CASE t.urgency
            WHEN 'Critical' THEN 1 WHEN 'High' THEN 2
            WHEN 'Normal' THEN 3 ELSE 4 END, t.number
        """,
        (local_date,),
    ).fetchall()
    yesterday = (now.date() - timedelta(days=1)).isoformat()
    # Only fully closed tickets count as "fixed yesterday". Status Fixed still
    # needs reporter confirmation and must not look done on the morning board.
    fixed_count = repository.connection.execute(
        """
        SELECT COUNT(*) FROM tickets
        WHERE status = 'Closed' AND date(fixed_at) = ?
        """,
        (yesterday,),
    ).fetchone()[0]
    groups: dict[str, list[str]] = {
        "Open": [],
        "In Progress": [],
        "Fixed": [],
    }
    status_icons = {"Open": "🆕", "In Progress": "🔄", "Fixed": "🛠️"}
    for row in rows:
        link = (
            topic_link(
                team_group_id,
                dashboard_topic_id,
                int(row["dashboard_card_id"]),
            )
            if row["dashboard_card_id"] is not None
            else ""
        )
        owner = (
            f" · {repository.user_label(int(row['assignee_id']))}"
            if row["assignee_id"] is not None
            else ""
        )
        age_days = int(row["age_days"] or 0)
        age = " · Today" if age_days <= 0 else f" · {age_days}d"
        urgency_icon = {
            "Critical": "🚨",
            "High": "🔺",
            "Normal": "▪️",
            "Low": "▫️",
        }.get(str(row["urgency"]), "•")
        status = str(row["status"])
        status_icon = status_icons.get(status, "•")
        suffix = " · awaiting confirm" if status == "Fixed" else ""
        groups[status].append(
            f"{status_icon} #{row['number']} {row['title']} · "
            f"{urgency_icon} {row['urgency']}{owner}{age}{suffix}\n{link}"
        )

    lines = [
        f"📋 {now.strftime('%A')} Issue Check",
        f"{now.day} {now.strftime('%B %Y')} · {len(rows)} need attention",
        "",
        f"🆕 Open ({len(groups['Open'])})",
        *(groups["Open"] or ["• None"]),
        "",
        f"🔄 In Progress ({len(groups['In Progress'])})",
        *(groups["In Progress"] or ["• None"]),
        "",
        f"🛠️ Awaiting confirmation ({len(groups['Fixed'])})",
        *(groups["Fixed"] or ["• None"]),
        "",
        f"✅ Closed after fix yesterday: {fixed_count}",
    ]
    return "\n".join(lines)


def next_dashboard_run(now: datetime, timezone: ZoneInfo) -> datetime:
    local = now.astimezone(timezone)
    candidate = datetime.combine(local.date(), time(9), timezone)
    if local >= candidate:
        candidate += timedelta(days=1)
    while candidate.weekday() >= 5:
        candidate += timedelta(days=1)
    return candidate


async def _edit_message_if_changed(
    bot: Bot,
    *,
    chat_id: int,
    message_id: int,
    text: str,
    reply_markup: object | None = None,
) -> bool:
    """Edit a message; ignore Telegram's 'not modified' rejection.

    Returns True when Telegram accepted a content change.
    """
    try:
        await bot.edit_message_text(
            chat_id=chat_id,
            message_id=message_id,
            text=text,
            reply_markup=reply_markup,
        )
        return True
    except TelegramAPIError as error:
        if "message is not modified" in str(error).lower():
            return False
        raise


async def publish_dashboard(
    bot: Bot,
    repository: Repository,
    team_group_id: int,
    dashboard_topic_id: int,
    now: datetime,
    *,
    also_update_message_id: int | None = None,
) -> int:
    """Publish/refresh today's Issue Check digest.

    If ``also_update_message_id`` is set (e.g. the team reminder pulse the admin
    pressed Refresh on), that message is rewritten to page 1 of the live digest
    so the list they are looking at actually updates — not only the stored
    daily digest post.
    """
    for ticket in repository.actionable_tickets():
        await create_ticket_card(
            bot,
            repository,
            team_group_id,
            dashboard_topic_id,
            ticket,
        )
    digest_date = now.date().isoformat()
    pages = dashboard_pages(
        build_dashboard(repository, now, team_group_id, dashboard_topic_id)
    )
    rows = repository.connection.execute(
        "SELECT page, message_id FROM dashboard_posts WHERE digest_date = ?",
        (digest_date,),
    ).fetchall()
    existing = {int(row["page"]): int(row["message_id"]) for row in rows}
    message_ids: list[int] = []
    for page, text in enumerate(pages, start=1):
        markup = dashboard_actions() if page == 1 else None
        if page in existing:
            message_id = existing[page]
            await _edit_message_if_changed(
                bot,
                chat_id=team_group_id,
                message_id=message_id,
                text=text,
                reply_markup=markup,
            )
        else:
            message = await bot.send_message(
                chat_id=team_group_id,
                message_thread_id=dashboard_topic_id,
                text=text,
                reply_markup=markup,
            )
            message_id = message.message_id
            with repository.connection:
                repository.connection.execute(
                    """
                    INSERT INTO dashboard_posts(digest_date, page, message_id)
                    VALUES (?, ?, ?)
                    """,
                    (digest_date, page, message_id),
                )
        message_ids.append(message_id)
    for page, message_id in existing.items():
        if page > len(pages):
            await bot.delete_message(team_group_id, message_id)
            with repository.connection:
                repository.connection.execute(
                    "DELETE FROM dashboard_posts WHERE digest_date = ? AND page = ?",
                    (digest_date, page),
                )

    # Refresh was often pressed on the morning team pulse, which is NOT the
    # stored digest post — rewrite that message so the open list clears.
    if also_update_message_id is not None and also_update_message_id not in message_ids:
        await _edit_message_if_changed(
            bot,
            chat_id=team_group_id,
            message_id=also_update_message_id,
            text=pages[0],
            reply_markup=dashboard_actions(),
        )
    return message_ids[0]


def dashboard_pages(text: str, limit: int = 4_000) -> list[str]:
    pages: list[str] = []
    current = ""
    for line in text.splitlines(keepends=True):
        if current and len(current) + len(line) > limit:
            pages.append(current.rstrip())
            current = ""
        while len(line) > limit:
            pages.append(line[:limit])
            line = line[limit:]
        current += line
    if current:
        pages.append(current.rstrip())
    return pages or [text]


async def safe_publish_dashboard(
    bot: Bot,
    repository: Repository,
    team_group_id: int,
    dashboard_topic_id: int,
    now: datetime,
) -> None:
    try:
        await publish_dashboard(bot, repository, team_group_id, dashboard_topic_id, now)
    except TelegramAPIError:
        LOGGER.exception("Dashboard update failed")

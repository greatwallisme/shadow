# Celery Patterns

Load this reference when implementing durable background tasks, scheduled jobs, or distributed task queues.

## Celery vs Alternatives

| Use Case | Choice | Reason |
|----------|--------|--------|
| Fire-and-forget, non-critical | FastAPI BackgroundTasks | Simple, no infrastructure |
| Durability required, retry needed | Celery + Redis/RabbitMQ | Survives restarts |
| Simple async queue within process | asyncio.Queue | No external dependencies |
| Scheduled/cron jobs | Celery beat | Distributed cron replacement |

## Project Structure

```
project/
├── src/
│   └── app/
│       ├── celery_app.py      # Celery instance
│       ├── tasks/             # Task modules
│       │   ├── __init__.py
│       │   ├── email.py
│       │   └── reports.py
│       └── main.py            # FastAPI app
├── worker/                    # Worker entry point
└── pyproject.toml
```

## Celery Application Setup

### Basic Configuration

```python
# celery_app.py
from celery import Celery

celery_app = Celery(
    "app",
    broker="redis://localhost:6379/0",
    backend="redis://localhost:6379/1",
    include=["app.tasks.email", "app.tasks.reports"]
)

celery_app.conf.update(
    task_serializer="json",
    accept_content=["json"],
    result_serializer="json",
    timezone="UTC",
    enable_utc=True,
    task_track_started=True,
    task_time_limit=30 * 60,  # 30 minutes
    task_soft_time_limit=25 * 60,  # 25 minutes
    task_acks_late=True,  # Ack only after task completes
    worker_prefetch_multiplier=1,  # Prevent one worker from hoarding tasks
)
```

### Environment-Specific Configuration

```python
import os

CELERY_CONFIG = {
    "broker_url": os.getenv("CELERY_BROKER", "redis://localhost:6379/0"),
    "result_backend": os.getenv("CELERY_BACKEND", "redis://localhost:6379/1"),
    "task_routes": {
        "app.tasks.email.*": {"queue": "email"},
        "app.tasks.reports.*": {"queue": "reports"},
    },
}

celery_app.conf.update(CELERY_CONFIG)
```

## Defining Tasks

### Basic Task

```python
# tasks/email.py
from app.celery_app import celery_app

@celery_app.task
def send_welcome_email(user_id: int, email: str):
    # Synchronous logic here
    send_email(email, "Welcome!")
    return {"status": "sent", "user_id": user_id}
```

### Task with Bind (Access to self)

```python
@celery_app.task(bind=True)
def long_running_task(self, total_items: int):
    for i in range(total_items):
        # Update progress
        self.update_state(state="PROGRESS", meta={"current": i, "total": total_items})
        process_item(i)
    return {"status": "complete"}
```

### Task with Retry

```python
from celery.exceptions import Retry

@celery_app.task(
    bind=True,
    max_retries=3,
    default_retry_delay=60  # seconds
)
def call_external_api(self, url: str):
    try:
        response = requests.get(url, timeout=10)
        response.raise_for_status()
        return response.json()
    except requests.RequestException as e:
        # Exponential backoff
        raise self.retry(exc=e, countdown=2 ** self.request.retries)
```

### Task Routing

```python
@celery_app.task(queue="high_priority")
def urgent_task(data: dict):
    process_urgently(data)
```

## Task Best Practices

### Idempotency

Tasks should be idempotent — safe to run multiple times:

```python
# Bad — not idempotent
@celery_app.task
def increment_counter(user_id: int):
    user = get_user(user_id)
    user.counter += 1
    save(user)

# Good — idempotent with unique constraint
@celery_app.task
def add_bonus(user_id: int, bonus_id: int):
    # Bonus has unique constraint on (user_id, bonus_id)
    Bonus.create(user_id=user_id, bonus_id=bonus_id)
```

### Transaction Safety

```python
from sqlalchemy.ext.asyncio import AsyncSession

@celery_app.task
def process_order(order_id: int):
    with get_db_session() as session:
        # All database work in transaction
        order = session.get(Order, order_id, with_for_update=True)
        if order.status != "pending":
            return {"status": "already_processed"}
        order.status = "processing"
        session.commit()

        # Do external work after commit
        notify_external_service(order_id)
        return {"status": "processed"}
```

### Task Arguments

NEVER pass database objects or ORM instances:

```python
# Bad — passes ORM object
@celery_app.task
def process_user(user: User):
    send_email(user.email)

# Good — passes primitive values
@celery_app.task
def process_user(user_id: int):
    user = User.get(user_id)
    send_email(user.email)
```

## Integration with FastAPI

### Triggering Tasks from Endpoints

```python
from fastapi import FastAPI, BackgroundTasks
from app.celery_app import celery_app
from app.tasks.email import send_welcome_email

app = FastAPI()

@app.post("/signup")
async def signup(email: str, password: str):
    user = await create_user(email, password)
    # Non-blocking — returns immediately
    send_welcome_email.delay(user.id, email)
    return {"user_id": user.id}
```

### Checking Task Status

```python
from celery.result import AsyncResult

@app.get("/tasks/{task_id}")
async def get_task_status(task_id: str):
    result = AsyncResult(task_id, app=celery_app)
    return {
        "task_id": task_id,
        "status": result.status,
        "result": result.result if result.ready() else None,
    }
```

### Chaining Tasks

```python
from celery import chain

@app.post("/import-data")
async def import_data(file_url: str):
    workflow = chain(
        download_file.s(file_url),
        process_data.s(),
        send_notification.s()
    )
    result = workflow.apply_async()
    return {"task_id": result.id}
```

### Group Tasks (Parallel)

```python
from celery import group

@app.post("/batch-process")
async def batch_process(item_ids: list[int]):
    job = group(process_item.s(item_id) for item_id in item_ids)
    result = job.apply_async()
    return {"task_id": result.id}
```

## Scheduled Tasks (Celery Beat)

### Configuration

```python
from celery.schedules import crontab

celery_app.conf.beat_schedule = {
    "cleanup-expired-tokens": {
        "task": "app.tasks.auth.cleanup_tokens",
        "schedule": crontab(hour=2, minute=0),  # 2 AM daily
    },
    "generate-daily-report": {
        "task": "app.tasks.reports.daily_report",
        "schedule": crontab(hour=8, minute=0),  # 8 AM daily
    },
    "refresh-cache": {
        "task": "app.tasks.cache.refresh",
        "schedule": 300.0,  # Every 5 minutes
    },
}
```

### Scheduled Task

```python
# tasks/auth.py
@celery_app.task
def cleanup_tokens():
    cutoff = datetime.now(timezone.utc) - timedelta(days=30)
    deleted_count = ExpiredToken.filter(created_at__lt=cutoff).delete()
    return {"deleted": deleted_count}
```

## Running Workers

### Basic Worker

```bash
celery -A app.celery_app worker --loglevel=info
```

### Specific Queue

```bash
celery -A app.celery_app worker --loglevel=info -Q email,reports
```

### Concurrency

```bash
# 4 worker processes
celery -A app.celery_app worker --concurrency=4

# One worker per CPU core (default)
celery -A app.celery_app worker

# Eventlet for green threads (I/O bound tasks)
celery -A app.celery_app worker -P eventlet
```

### Production Command

```bash
celery multi start w1 w2 w3 \
    -A app.celery_app \
    --pidfile=/var/run/celery/%n.pid \
    --logfile=/var/log/celery/%n%I.log \
    --loglevel=info
```

## Monitoring

### Flower (Web Monitor)

```bash
pip install flower
celery -A app.celery_app flower
```

Access at http://localhost:5555

### Programmatic Monitoring

```python
from celery import current_app

def get_active_tasks():
    inspect = current_app.control.inspect()
    active = inspect.active()
    return active

def get_worker_stats():
    inspect = current_app.control.inspect()
    stats = inspect.stats()
    return stats
```

## Error Handling

### Task Failure Handling

```python
@celery_app.task(
    autoretry_for=(ConnectionError,),
    max_retries=3,
    retry_backoff=True,
    retry_backoff_max=600,
    retry_jitter=True
)
def unreliable_task(url: str):
    response = requests.get(url)
    return response.json()
```

### On Failure Callback

```python
from celery import Task

class CallbackTask(Task):
    def on_failure(self, exc, task_id, args, kwargs, einfo):
        notify_admin(f"Task {task_id} failed: {exc}")
        super().on_failure(exc, task_id, args, kwargs, einfo)

@celery_app.task(base=CallbackTask)
def important_task(data: dict):
    process(data)
```

## Testing

### Mocking Celery in Tests

```python
import pytest
from unittest.mock import patch
from app.tasks.email import send_welcome_email

@pytest.mark.asyncio
async def test_signup_schedules_email():
    with patch.object(send_welcome_email, "delay") as mock_delay:
        response = await client.post("/signup", json={"email": "test@example.com"})
        assert response.status_code == 201
        mock_delay.assert_called_once()
```

### Running Tasks Synchronously in Tests

```python
@pytest.fixture
def celery_config():
    return {
        "task_always_eager": True,  # Execute tasks synchronously
        "task_eager_propagates": True,  # Propagate exceptions
    }

def test_send_welcome_email(celery_config):
    result = send_welcome_email.apply(args=[1, "test@example.com"])
    assert result.result["status"] == "sent"
```

## Common Patterns

### Task Signature for Reuse

```python
from celery import signature

# Define signature
email_task = send_welcome_email.s(user_id, email)

# Use later
email_task.apply_async()

# Or in chain
chain(email_task, notify_admin.s()).apply_async()
```

### Dynamic Task Routing

```python
celery_app.conf.task_routes = {
    "app.tasks.*": "general_queue",
}

# Or function-based routing
def route_task(name, args, kwargs, options, task=None, **kw):
    if "urgent" in name:
        return {"queue": "urgent"}
    return {"queue": "default"}

celery_app.conf.task_router = route_task
```

### Task Time Limits

```python
@celery_app.task(
    time_limit=3600,      # Hard limit (1 hour) — raises exception
    soft_time_limit=3300  # Soft limit (55 min) — raises SoftTimeLimitExceeded
)
def long_task(data: dict):
    try:
        process_large_data(data)
    except SoftTimeLimitExceeded:
        save_progress()
        raise  # Re-raise to acknowledge
```

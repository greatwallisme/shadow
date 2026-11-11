# Deployment Patterns

Load this reference when deploying Python services, configuring Docker containers, setting up systemd services, or configuring production servers.

## ASGI Server Selection

| Use Case | Server | Reason |
|----------|--------|--------|
| Development | Uvicorn dev | Auto-reload, simple |
| Production (single) | Uvicorn | Fast, built-in |
| Production (multi-worker) | Gunicorn + Uvicorn workers | Process management |
| High performance | Hypercorn | HTTP/2 support |

## Uvicorn

### Development Server

```bash
uv run uvicorn app.main:app --reload --host 0.0.0.0 --port 8000
```

### Production Server

```bash
uvicorn app.main:app --host 0.0.0.0 --port 8000 --workers 4
```

### Uvicorn Options

| Option | Description | Default |
|--------|-------------|---------|
| `--host` | Bind host | 127.0.0.1 |
| `--port` | Bind port | 8000 |
| `--workers` | Number of worker processes | 1 (auto: $CPU_COUNT * 2 + 1) |
| `--loop` | Event loop (uvloop/asyncio) | auto |
| `--log-level` | Log level | info |
| `--access-log` | Enable access log | false |
| `--no-access-log` | Disable access log | - |

## Gunicorn + Uvicorn Workers

### Basic Command

```bash
gunicorn app.main:app \
    --workers 4 \
    --worker-class uvicorn.workers.UvicornWorker \
    --bind 0.0.0.0:8000 \
    --access-logfile - \
    --error-logfile - \
    --log-level info
```

### Worker Count Calculation

```python
# Formula: (2 x $CPU_COUNT) + 1
# For 4 cores: (2 x 4) + 1 = 9 workers

import os
workers = (2 * os.cpu_count()) + 1
```

### Gunicorn Configuration File

```python
# gunicorn_conf.py
import os

workers = (2 * os.cpu_count()) + 1
worker_class = "uvicorn.workers.UvicornWorker"
bind = "0.0.0.0:8000"
accesslog = "-"  # stdout
errorlog = "-"   # stderr
loglevel = "info"

# Timeout settings
timeout = 120
keepalive = 2

# Graceful restart
graceful_timeout = 30

# Max requests before worker restart (memory leaks)
max_requests = 1000
max_requests_jitter = 100

# Preload app for memory sharing
preload_app = True

def when_ready(server):
    print("Gunicorn server ready.")

def worker_int(worker):
    print(f"Worker {worker.pid} initialized")
```

### Run with Config

```bash
gunicorn -c gunicorn_conf.py app.main:app
```

## Docker

### Multi-stage Dockerfile

```dockerfile
# Builder stage
FROM python:3.12-slim as builder

WORKDIR /app

# Install uv for faster dependency resolution
COPY --from=ghcr.io/astral-sh/uv:latest /uv /usr/local/bin/uv
COPY pyproject.toml uv.lock ./

# Install dependencies
RUN uv sync --frozen --no-dev --no-editable

# Final stage
FROM python:3.12-slim

WORKDIR /app

# Copy uv and dependencies from builder
COPY --from=builder /usr/local/bin/uv /usr/local/bin/uv
COPY --from=builder /app/.venv /app/.venv
COPY --from=builder /app/pyproject.toml /app/pyproject.toml

# Copy application code
COPY ./src /app/src

# Set PATH to use venv
ENV PATH="/app/.venv/bin:$PATH"

# Non-root user
RUN useradd -m -u 1000 appuser && chown -R appuser:appuser /app
USER appuser

# Health check
HEALTHCHECK --interval=30s --timeout=10s --start-period=5s --retries=3 \
    CMD curl -f http://localhost:8000/health || exit 1

EXPOSE 8000

CMD ["gunicorn", "-c", "gunicorn_conf.py", "app.main:app"]
```

### Docker Compose

```yaml
# docker-compose.yml
version: "3.8"

services:
  app:
    build: .
    ports:
      - "8000:8000"
    environment:
      - DATABASE_URL=postgresql+asyncpg://user:pass@db:5432/app
      - REDIS_URL=redis://redis:6379/0
    depends_on:
      - db
      - redis
    restart: unless-stopped
    healthcheck:
      test: ["CMD", "curl", "-f", "http://localhost:8000/health"]
      interval: 30s
      timeout: 10s
      retries: 3

  db:
    image: postgres:16-alpine
    environment:
      POSTGRES_USER: user
      POSTGRES_PASSWORD: pass
      POSTGRES_DB: app
    volumes:
      - postgres_data:/var/lib/postgresql/data
    restart: unless-stopped

  redis:
    image: redis:7-alpine
    restart: unless-stopped

  celery_worker:
    build: .
    command: celery -A app.celery_app worker --loglevel=info
    environment:
      - CELERY_BROKER=redis://redis:6379/0
      - CELERY_BACKEND=redis://redis:6379/1
      - DATABASE_URL=postgresql+asyncpg://user:pass@db:5432/app
    depends_on:
      - db
      - redis
    restart: unless-stopped

  celery_beat:
    build: .
    command: celery -A app.celery_app beat --loglevel=info
    environment:
      - CELERY_BROKER=redis://redis:6379/0
      - CELERY_BACKEND=redis://redis:6379/1
    depends_on:
      - redis
    restart: unless-stopped

volumes:
  postgres_data:
```

## systemd Service

### Application Service

```ini
# /etc/systemd/system/myapp.service
[Unit]
Description=My FastAPI Application
After=network.target postgresql.service redis.service
Wants=postgresql.service redis.service

[Service]
Type=notify
User=myapp
Group=myapp
WorkingDirectory=/opt/myapp
Environment="PATH=/opt/myapp/.venv/bin:/usr/bin"
EnvironmentFile=/etc/myapp/environment.conf

ExecStart=/opt/myapp/.venv/bin/gunicorn -c gunicorn_conf.py app.main:app
ExecReload=/bin/kill -s HUP $MAINPID
Restart=always
RestartSec=5
TimeoutStopSec=30

# Security
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/log/myapp /var/lib/myapp

[Install]
WantedBy=multi-user.target
```

### Celery Worker Service

```ini
# /etc/systemd/system/myapp-celery.service
[Unit]
Description=Celery Worker for My Application
After=network.target redis.service

[Service]
Type=forking
User=myapp
Group=myapp
WorkingDirectory=/opt/myapp
Environment="PATH=/opt/myapp/.venv/bin:/usr/bin"
EnvironmentFile=/etc/myapp/environment.conf

ExecStart=/opt/myapp/.venv/bin/celery multi start worker \
    -A app.celery_app \
    --pidfile=/var/run/celery/%n.pid \
    --logfile=/var/log/celery/%n%I.log \
    --loglevel=INFO

ExecStop=/opt/myapp/.venv/bin/celery multi stopwait worker \
    --pidfile=/var/run/celery/%n.pid

Restart=always

[Install]
WantedBy=multi-user.target
```

### Celery Beat Service

```ini
# /etc/systemd/system/myapp-beat.service
[Unit]
Description=Celery Beat for My Application
After=network.target redis.service

[Service]
Type=simple
User=myapp
Group=myapp
WorkingDirectory=/opt/myapp
Environment="PATH=/opt/myapp/.venv/bin:/usr/bin"
EnvironmentFile=/etc/myapp/environment.conf

ExecStart=/opt/myapp/.venv/bin/celery -A app.celery_app beat \
    --pidfile=/var/run/celery/beat.pid \
    --logfile=/var/log/celery/beat.log \
    --loglevel=INFO

Restart=always

[Install]
WantedBy=multi-user.target
```

### Environment File

```bash
# /etc/myapp/environment.conf
DATABASE_URL=postgresql+asyncpg://user:pass@localhost/myapp
REDIS_URL=redis://localhost:6379/0
CELERY_BROKER=redis://localhost:6379/0
CELERY_BACKEND=redis://localhost:6379/1
SECRET_KEY=your-secret-key
LOG_LEVEL=info
```

## Nginx Reverse Proxy

### Basic Configuration

```nginx
# /etc/nginx/sites-available/myapp
server {
    listen 80;
    server_name example.com;

    # Redirect HTTP to HTTPS
    return 301 https://$server_name$request_uri;
}

server {
    listen 443 ssl http2;
    server_name example.com;

    ssl_certificate /etc/ssl/certs/myapp.crt;
    ssl_certificate_key /etc/ssl/private/myapp.key;
    ssl_protocols TLSv1.2 TLSv1.3;
    ssl_ciphers HIGH:!aNULL:!MD5;

    # Body size limit for file uploads
    client_max_body_size 100M;

    # Timeouts
    proxy_connect_timeout 60s;
    proxy_send_timeout 60s;
    proxy_read_timeout 60s;

    location / {
        proxy_pass http://127.0.0.1:8000;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
    }

    # WebSocket support
    location /ws/ {
        proxy_pass http://127.0.0.1:8000;
        proxy_http_version 1.1;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        proxy_set_header Host $host;
        proxy_read_timeout 86400;
    }

    # Health check endpoint (no auth)
    location /health {
        proxy_pass http://127.0.0.1:8000;
        access_log off;
    }
}
```

## Monitoring

### Health Check Endpoint

```python
# app/main.py
from fastapi import FastAPI
from sqlalchemy.ext.asyncio import AsyncSession

app = FastAPI()

@app.get("/health")
async def health_check(session: AsyncSession = Depends(get_db)):
    # Check database
    try:
        await session.execute(text("SELECT 1"))
    except Exception as e:
        raise HTTPException(status_code=503, detail="Database unavailable")

    # Check Redis
    try:
        await redis.ping()
    except Exception as e:
        raise HTTPException(status_code=503, detail="Redis unavailable")

    return {"status": "healthy"}
```

### Prometheus Metrics

```python
# app/monitoring.py
from prometheus_client import Counter, Histogram, generate_latest
from fastapi import Response

request_count = Counter(
    "http_requests_total",
    "Total HTTP requests",
    ["method", "endpoint", "status"]
)

request_duration = Histogram(
    "http_request_duration_seconds",
    "HTTP request duration",
    ["method", "endpoint"]
)

@app.middleware("http")
async def monitor_requests(request: Request, call_next):
    start = time.time()
    response = await call_next(request)
    duration = time.time() - start

    request_count.labels(
        method=request.method,
        endpoint=request.url.path,
        status=response.status_code
    ).inc()

    request_duration.labels(
        method=request.method,
        endpoint=request.url.path
    ).observe(duration)

    return response

@app.get("/metrics")
async def metrics():
    return Response(content=generate_latest(), media_type="text/plain")
```

### Structured Logging

```python
# app/logging.py
import structlog
import logging

structlog.configure(
    processors=[
        structlog.stdlib.filter_by_level,
        structlog.stdlib.add_logger_name,
        structlog.stdlib.add_log_level,
        structlog.stdlib.PositionalArgumentsFormatter(),
        structlog.processors.TimeStamper(fmt="iso"),
        structlog.processors.StackInfoRenderer(),
        structlog.processors.format_exc_info,
        structlog.processors.UnicodeDecoder(),
        structlog.processors.JSONRenderer()
    ],
    context_class=dict,
    logger_factory=structlog.stdlib.LoggerFactory(),
    cache_logger_on_first_use=True,
)

logger = structlog.get_logger()

# Usage
logger.info("user_action", user_id=user.id, action="login")
```

## Performance Tuning

### Database Connection Pool

```python
engine = create_async_engine(
    DATABASE_URL,
    pool_size=20,           # Per worker
    max_overflow=40,        # Additional connections
    pool_timeout=30,
    pool_recycle=3600,      # Recycle after 1 hour
    pool_pre_ping=True,     # Test connections
)
```

### Uvicorn Worker Optimization

```bash
# Calculate workers based on CPU and I/O
# I/O bound: workers = CPU_COUNT * 2 + 1
# CPU bound: workers = CPU_COUNT

# For I/O bound (most APIs)
WORKERS=$(($(nproc) * 2 + 1))

uvicorn app.main:app --workers $WORKERS
```

### Nginx Buffer Optimization

```nginx
proxy_buffering on;
proxy_buffer_size 4k;
proxy_buffers 8 4k;
proxy_busy_buffers_size 8k;
```

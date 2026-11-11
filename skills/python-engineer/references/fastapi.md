# FastAPI Patterns

Load this reference when building FastAPI APIs, implementing middleware, or handling authentication.

## Project Structure

```
project/
├── src/
│   └── app/
│       ├── __init__.py
│       ├── main.py           # Application entry point
│       ├── dependencies.py   # Dependency injection
│       ├── routers/          # Route modules
│       │   ├── __init__.py
│       │   ├── users.py
│       │   └── items.py
│       ├── models/           # Pydantic models
│       │   ├── user.py
│       │   └── item.py
│       ├── middleware/       # Custom middleware
│       └── services/         # Business logic
├── tests/
└── pyproject.toml
```

## Dependency Injection

### Basic Dependencies

```python
from fastapi import Depends, Header, HTTPException, status

async def get_user_agent(user_agent: str = Header(...)):
    return user_agent

@app.get("/")
async def root(ua: str = Depends(get_user_agent)):
    return {"user_agent": ua}
```

### Database Dependencies

```python
from sqlalchemy.ext.asyncio import AsyncSession

async def get_db(session: AsyncSession = Depends(get_async_session)):
    try:
        yield session
        await session.commit()
    except Exception:
        await session.rollback()
        raise
```

### Authentication Dependencies

```python
from fastapi.security import HTTPBearer, HTTPAuthorizationCredentials

security = HTTPBearer()

async def get_current_user(
    credentials: HTTPAuthorizationCredentials = Depends(security)
) -> User:
    token = credentials.credentials
    user = await verify_token(token)
    if not user:
        raise HTTPException(
            status_code=status.HTTP_401_UNAUTHORIZED,
            detail="Invalid authentication"
        )
    return user

@app.get("/users/me")
async def read_users_me(current_user: User = Depends(get_current_user)):
    return current_user
```

## Request State vs Global State

NEVER use global variables for request-scoped data:

```python
# Bad — global state
current_request = None

@app.post("/")
async def root():
    global current_request
    current_request = {"data": ...}
```

```python
# Good — use Request.state
from fastapi import Request

@app.post("/")
async def root(request: Request):
    request.state.user_id = user_id
    request.state.audit_data = {...}
```

## Response Models

Always declare response_model for validation:

```python
from pydantic import BaseModel, EmailStr

class UserResponse(BaseModel):
    id: int
    email: EmailStr
    is_active: bool

@app.get("/users/{user_id}", response_model=UserResponse)
async def get_user(user_id: int):
    user = await db.get_user(user_id)
    return user  # Validated against UserResponse
```

Exclude fields from response:

```python
class UserCreate(BaseModel):
    email: EmailStr
    password: str  # Should NOT appear in responses

@app.post("/users", response_model=UserResponse, response_model_exclude={"password"})
async def create_user(user: UserCreate):
    return created_user
```

## Background Tasks

For fire-and-forget tasks:

```python
from fastapi import BackgroundTasks

def send_email(email: str, message: str):
    # Send email logic
    pass

@app.post("/signup")
async def signup(email: str, background_tasks: BackgroundTasks):
    background_tasks.add_task(send_email, email, "Welcome!")
    return {"message": "Signup complete"}
```

For durable queues, use Celery (see celery.md reference).

## Middleware

### Custom Middleware

```python
from fastapi import Request
from starlette.middleware.base import BaseHTTPMiddleware

class TimingMiddleware(BaseHTTPMiddleware):
    async def dispatch(self, request: Request, call_next):
        import time
        start = time.time()
        response = await call_next(request)
        duration = time.time() - start
        response.headers["X-Process-Time"] = str(duration)
        return response

app.add_middleware(TimingMiddleware)
```

### CORS Middleware

```python
from fastapi.middleware.cors import CORSMiddleware

app.add_middleware(
    CORSMiddleware,
    allow_origins=["https://example.com"],
    allow_credentials=True,
    allow_methods=["*"],
    allow_headers=["*"],
)
```

## WebSockets

```python
from fastapi import WebSocket

@app.websocket("/ws")
async def websocket_endpoint(websocket: WebSocket):
    await websocket.accept()
    try:
        while True:
            data = await websocket.receive_text()
            await websocket.send_text(f"Received: {data}")
    except WebSocketDisconnect:
        logger.info("WebSocket disconnected")
```

### Connection Management

```python
class ConnectionManager:
    def __init__(self):
        self.active_connections: list[WebSocket] = []

    async def connect(self, websocket: WebSocket):
        await websocket.accept()
        self.active_connections.append(websocket)

    async def broadcast(self, message: str):
        for connection in self.active_connections:
            await connection.send_text(message)

manager = ConnectionManager()

@app.websocket("/ws/{client_id}")
async def websocket_endpoint(websocket: WebSocket, client_id: int):
    await manager.connect(websocket)
    await manager.broadcast(f"Client {client_id} joined")
```

## Exception Handling

```python
from fastapi import FastAPI, Request, status
from fastapi.responses import JSONResponse

class AppException(Exception):
    def __init__(self, status_code: int, detail: str):
        self.status_code = status_code
        self.detail = detail

@app.exception_handler(AppException)
async def app_exception_handler(request: Request, exc: AppException):
    return JSONResponse(
        status_code=exc.status_code,
        content={"detail": exc.detail},
    )
```

## Testing

```python
import pytest
from httpx import AsyncClient, ASGITransport

@pytest.mark.asyncio
async def test_create_user(client: AsyncClient):
    response = await client.post(
        "/users",
        json={"email": "test@example.com", "password": "secret"}
    )
    assert response.status_code == 201
    assert response.json()["email"] == "test@example.com"

# conftest.py
@pytest.fixture
async def client():
    from main import app
    transport = ASGITransport(app=app)
    async with AsyncClient(transport=transport, base_url="http://test") as ac:
        yield ac
```

## Common Patterns

### Pagination

```python
from pydantic import BaseModel

class PaginatedResponse(BaseModel, generic=True):
    items: list[T]
    total: int
    page: int
    size: int

@app.get("/items", response_model=PaginatedResponse[Item])
async def list_items(page: int = 1, size: int = 10):
    offset = (page - 1) * size
    items = await db.get_items(offset, size)
    total = await db.count_items()
    return PaginatedResponse(items=items, total=total, page=page, size=size)
```

### Rate Limiting

```python
from slowapi import Limiter
from slowapi.util import get_remote_address

limiter = Limiter(key_func=get_remote_address)
app.state.limiter = limiter

@app.post("/contact")
@limiter.limit("5/minute")
async def contact(request: Request):
    return {"message": "Message sent"}
```

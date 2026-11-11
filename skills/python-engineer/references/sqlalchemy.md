# SQLAlchemy Patterns

Load this reference when working with SQLAlchemy 2.0, async database operations, or Alembic migrations.

## SQLAlchemy 2.0 vs 1.4 Style

### 2.0 Style (Correct)

```python
from sqlalchemy import select
from sqlalchemy.ext.asyncio import AsyncSession

async def get_user(session: AsyncSession, user_id: int) -> User | None:
    stmt = select(User).where(User.id == user_id)
    result = await session.execute(stmt)
    return result.scalar_one_or_none()
```

### 1.4 Style (NEVER Use)

```python
# NEVER — legacy Query API
def get_user(session, user_id):
    return session.query(User).filter(User.id == user_id).first()
```

## Async Session Management

### Engine and Session Creation

```python
from sqlalchemy.ext.asyncio import create_async_engine, AsyncSession, async_sessionmaker

engine = create_async_engine(
    "postgresql+asyncpg://user:pass@host/db",
    echo=False,
    pool_size=10,
    max_overflow=20,
)

async_session_maker = async_sessionmaker(
    engine,
    class_=AsyncSession,
    expire_on_commit=False,
)

async def get_session() -> AsyncSession:
    async with async_session_maker() as session:
        yield session
```

### Context Manager Pattern

```python
async def create_user(name: str, email: str) -> User:
    async with async_session_maker() as session:
        async with session.begin():
            user = User(name=name, email=email)
            session.add(user)
            await session.flush()
            await session.refresh(user)
            return user
```

### Dependency Injection for FastAPI

```python
from fastapi import Depends

async def get_db(
    session: AsyncSession = Depends(get_session)
) -> AsyncSession:
    return session

@app.post("/users")
async def create_user_endpoint(
    data: UserCreate,
    session: AsyncSession = Depends(get_db)
):
    user = await create_user_from_data(session, data)
    return user
```

## Model Definitions

### DeclarativeBase (2.0)

```python
from sqlalchemy.orm import DeclarativeBase, Mapped, mapped_column
from sqlalchemy import String, Integer, DateTime, func

class Base(DeclarativeBase):
    pass

class User(Base):
    __tablename__ = "users"

    id: Mapped[int] = mapped_column(primary_key=True)
    name: Mapped[str] = mapped_column(String(100))
    email: Mapped[str] = mapped_column(String(255), unique=True, index=True)
    created_at: Mapped[datetime] = mapped_column(
        DateTime(timezone=True),
        server_default=func.now()
    )
    updated_at: Mapped[datetime] = mapped_column(
        DateTime(timezone=True),
        server_default=func.now(),
        onupdate=func.now()
    )
```

### Relationships

```python
from sqlalchemy.orm import relationship
from sqlalchemy import ForeignKey

class Order(Base):
    __tablename__ = "orders"

    id: Mapped[int] = mapped_column(primary_key=True)
    user_id: Mapped[int] = mapped_column(ForeignKey("users.id"))

    user: Mapped[User] = relationship(back_populates="orders")

class User(Base):
    # ... other fields ...
    orders: Mapped[list[Order]] = relationship(
        back_populates="user",
        order_by="Order.id.desc()"
    )
```

## Query Patterns

### WHERE Clauses

```python
# Single condition
stmt = select(User).where(User.is_active == True)

# Multiple conditions (AND)
stmt = select(User).where(
    User.is_active == True,
    User.created_at >= datetime(2024, 1, 1)
)

# OR conditions
from sqlalchemy import or_
stmt = select(User).where(
    or_(User.email.like("%@company.com"), User.is_staff == True)
)

# IN clause
stmt = select(User).where(User.id.in_([1, 2, 3]))
```

### JOIN

```python
# Inner join
stmt = (
    select(Order, User)
    .join(User, Order.user_id == User.id)
    .where(User.is_active == True)
)

# Left outer join
stmt = (
    select(Order, User)
    .join(User, Order.user_id == User.id, isouter=True)
)
```

### Aggregation

```python
from sqlalchemy import func

# Count
stmt = select(func.count(User.id)).where(User.is_active == True)
result = await session.execute(stmt)
count = result.scalar()

# Group by
stmt = (
    select(User.role, func.count(User.id))
    .group_by(User.role)
)

# Sum with join
stmt = (
    select(User.name, func.sum(Order.total))
    .join(Order)
    .group_by(User.id)
)
```

## N+1 Query Prevention

### Problem: N+1 Queries

```python
# Bad — N+1 query
orders = await session.execute(select(Order))
for order in orders.scalars():
    print(order.customer.name)  # Separate query for each order
```

### Solution: Eager Loading

```python
from sqlalchemy.orm import selectinload, joinedload

# selectinload — good for collections
stmt = (
    select(Order)
    .options(selectinload(Order.customer))
)
orders = await session.execute(stmt)
for order in orders.scalars():
    print(order.customer.name)  # No additional queries

# joinedload — good for single relationships
stmt = (
    select(Order)
    .options(joinedload(Order.customer))
)

# Multiple levels
stmt = (
    select(Order)
    .options(
        selectinload(Order.items)
        .selectinload(OrderItem.product)
    )
)
```

### Load Only Needed Columns

```python
from sqlalchemy.orm import load_only

stmt = select(User).options(load_only(User.name, User.email))
```

## Transactions

### Explicit Transaction Control

```python
async def transfer_money(
    session: AsyncSession,
    from_id: int,
    to_id: int,
    amount: int
) -> None:
    async with session.begin():
        from_account = await session.get(Account, from_id, with_for_update=True)
        to_account = await session.get(Account, to_id, with_for_update=True)

        from_account.balance -= amount
        to_account.balance += amount

        # Automatic commit on success, rollback on exception
```

### Nested Transactions (Savepoints)

```python
async def process_order(session: AsyncSession, order_data: dict):
    async with session.begin():
        # Outer transaction
        order = Order(**order_data)
        session.add(order)
        await session.flush()

        try:
            async with session.begin_nested():
                # Savepoint — can be rolled back independently
                inventory = await session.get(Inventory, order_data["item_id"])
                inventory.quantity -= order_data["quantity"]
        except InsufficientStockError:
            # Rollback only the savepoint, continue outer transaction
            pass
```

## Migrations with Alembic

### Environment Setup

```python
# alembic/env.py
from alembic import context
from sqlalchemy.ext.asyncio import async_engine_from_config

config = context.config
engine = async_engine_from_config(config.get_section(config.config_ini_section))

async def run_migrations():
    async with engine.connect() as connection:
        await connection.run_sync(do_run_migrations)

def do_run_migrations(connection):
    context.configure(connection=connection)
    with context.begin_transaction():
        context.run_migrations()
```

### Migration Script

```python
# alembic/versions/001_add_user_table.py
from alembic import op
import sqlalchemy as sa

def upgrade():
    op.create_table(
        "users",
        sa.Column("id", sa.Integer(), primary_key=True),
        sa.Column("name", sa.String(100), nullable=False),
        sa.Column("email", sa.String(255), nullable=False),
        sa.Column("created_at", sa.DateTime(timezone=True), server_default=sa.func.now()),
        sa.UniqueConstraint("email"),
    )
    op.create_index("ix_users_email", "users", ["email"])

def downgrade():
    op.drop_index("ix_users_email", "users")
    op.drop_table("users")
```

### Zero-Downtime Migration Strategy

```python
# Step 1: Add new column (nullable)
def upgrade():
    op.add_column("users", sa.Column("new_field", sa.String(), nullable=True))

# Step 2: Backfill data (separate migration or script)
# Step 3: Make column non-nullable
def upgrade():
    op.alter_column("users", "new_field", nullable=False)

# Step 4: Remove old column
def upgrade():
    op.drop_column("users", "old_field")
```

## Connection Pooling

### Pool Configuration

```python
engine = create_async_engine(
    "postgresql+asyncpg://...",
    pool_size=5,           # Number of connections to maintain
    max_overflow=10,        # Additional connections under load
    pool_timeout=30,        # Seconds to wait for connection
    pool_recycle=3600,      # Recycle connections after 1 hour
    pool_pre_ping=True,     # Test connections before use
)
```

## Common Patterns

### Soft Delete

```python
from sqlalchemy import Column, Boolean, DateTime

class User(Base):
    __tablename__ = "users"

    id = Column(Integer, primary_key=True)
    is_deleted = Column(Boolean, default=False, index=True)
    deleted_at = Column(DateTime(timezone=True), nullable=True)

# Query with soft delete filter
stmt = select(User).where(User.is_deleted == False)
```

### Timestamp Tracking

```python
from sqlalchemy import event
from datetime import datetime, timezone

class TimestampMixin:
    created_at = Column(DateTime(timezone=True), default=lambda: datetime.now(timezone.utc))
    updated_at = Column(DateTime(timezone=True), onupdate=lambda: datetime.now(timezone.utc))

@event.listens_for(TimestampMixin, "before_update", propagate=True)
def timestamp_before_update(mapper, connection, target):
    target.updated_at = datetime.now(timezone.utc)
```

### Bulk Operations

```python
# Bulk insert
await session.execute(
    insert(User),
    [
        {"name": "Alice", "email": "alice@example.com"},
        {"name": "Bob", "email": "bob@example.com"},
    ]
)

# Bulk update (no objects loaded)
await session.execute(
    update(User)
    .where(User.is_active == False)
    .values(last_login_at=datetime.now(timezone.utc))
)
```

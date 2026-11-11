# Robyn Advanced Development Guide

## 1.0 Core Architecture Deep Dive

### 1.1 Chapter Introduction

Robyn framework's exceptional performance stems from its unique hybrid architecture that ingeniously blends Python's development efficiency with Rust's ultimate performance. For developers seeking to fully harness Robyn's performance potential and master its advanced features, a deep understanding of its underlying design principles is essential. This chapter will dissect Robyn's core architecture to reveal the secrets behind its high performance.

### 1.2 Hybrid Python-Rust Design

Robyn employs a carefully designed two-layer architecture that clearly delineates responsibilities between Python and Rust to achieve optimal balance between performance and usability.

| Layer | Primary Responsibilities |
|-------|---------------------------|
| Python Layer | Provides developer-facing APIs, route configuration, middleware, business logic execution, and response formatting. Developers primarily write application code at this layer. |
| Rust Layer | Handles all performance-sensitive operations including HTTP request parsing, URL route matching, WebSocket connection management, static file serving, and response serialization and transmission. |

The bridge between these two layers is PyO3 technology. PyO3 enables Rust code to seamlessly call Python functions and expose Rust data structures to Python, and vice versa. It is this efficient interoperability that allows Robyn to delegate heavy I/O and computation tasks to Rust without sacrificing Python's simplicity.

A typical request execution flow is as follows:

- **Request Arrival**: An HTTP request first reaches the HTTP parser at the Rust layer.
- **Route Matching**: The Rust layer's matchit routing engine efficiently matches the requested URL path and extracts path parameters.
- **Python Invocation**: The Rust layer calls the corresponding route handler function registered at the Python layer via PyO3 bridging.
- **Business Logic Execution**: Developer-written Python business logic (such as database queries, data processing) is executed.
- **Return to Rust**: The Python handler returns a response (typically a dictionary), which is passed back to the Rust layer.
- **Response Generation**: The Rust layer efficiently serializes the Python-returned data into an HTTP response and sends it to the client through underlying I/O mechanisms.

### 1.3 Key Performance Optimization Mechanisms

Robyn's architecture incorporates several key performance optimization strategies that make it stand out among numerous Python web frameworks.

**First is the "Const Routes" mechanism.** For endpoints whose response content never changes (such as health checks or static configuration interfaces), this optimization can be activated by setting `const=True` in the route decorator. Robyn pre-computes and caches the route's response at application startup. When a request hits a constant route, the Rust layer returns the cached response directly from memory, completely bypassing the Python interpreter and business logic execution, thereby achieving ultimate response speed.

```python
# The /health route response is cached at the Rust layer, no Python code execution needed
@app.get("/health", const=True)
def health_check():
    return {"status": "healthy", "version": "1.0"}
```

**Secondly, Robyn extensively employs zero-copy request processing technology** at the底层 to maximize memory efficiency. Specifically, string data such as request bodies is passed by reference rather than memory copy between the Python and Rust layers, greatly reducing data copying overhead. Additionally, response buffers are effectively reused across different requests, further reducing memory allocation frequency and CPU consumption, with particularly significant effects in scenarios involving large request bodies and high concurrency.

**Finally, Robyn cleverly integrates Python's asyncio with Rust's asynchronous runtime**, providing different execution models for synchronous and asynchronous handlers to maximize concurrent performance.

- **Synchronous handlers** execute in a separate thread pool. This prevents CPU-intensive or blocking operations (like `time.sleep()`) from occupying the main event loop, ensuring the application can continue processing other concurrent requests.

```python
# This handler runs in a separate thread pool, not blocking the main event loop
@app.get("/sync")
def sync_handler(request):
    time.sleep(1)  # Blocking operation
    return "Done"
```

- **Asynchronous handlers** execute directly in the main async runtime, which is the most efficient approach for I/O-intensive operations (such as database queries, API calls), enabling maximum concurrent throughput.

```python
# This handler runs in the main async runtime for efficient I/O concurrency
@app.get("/async")
async def async_handler(request):
    await asyncio.sleep(1)  # Non-blocking I/O wait
    return "Done"
```

---

## 2.0 Advanced Routing and Request Processing

### 2.1 Chapter Introduction

Route definition and parameter injection are cornerstones of any web framework. On this foundation, Robyn provides highly flexible and automated mechanisms that greatly simplify the API building process. This chapter will explore how to leverage Robyn's powerful parameter injection system, flexible URL patterns, and modular route organization to build well-structured, complex APIs.

### 2.2 Mastering Parameter Injection

Robyn's powerful parameter injection system automatically analyzes route handler function signatures and injects required request components based on type annotations or parameter names, making code more concise and maintainable.

**Type-Based Injection**

By adding type annotations to function parameters, developers can clearly declare their dependencies on request components. This approach not only enhances code readability but also provides type checking and auto-completion support from modern IDEs.

```python
from robyn import Request, QueryParams, Headers
from robyn.types import PathParams, RequestBody

@app.post("/users/:user_id/posts/:post_id")
async def update_post(
    # Robyn automatically injects the following parameters based on type annotations
    request: Request,         # Complete request object
    path_params: PathParams,  # Path parameters, e.g., {"user_id": "123", "post_id": "456"}
    query_params: QueryParams,# URL query parameters, e.g., ?draft=true
    headers: Headers,         # Request headers
    body: RequestBody         # Raw request body
):
    user_id = path_params["user_id"]
    is_draft = query_params.get("draft") == "true"
    content_type = headers.get("content-type")
    return {"user_id": user_id, "body_size": len(body)}
```

**Name-Based Injection**

When type annotations are inconvenient, Robyn can also complete injection through a set of predefined reserved parameter names.

```python
# Robyn injects query_params, path_params, etc. by parameter name
@app.get("/search/:category")
def search_handler(
    query_params,   # Injected by name
    path_params,    # Injected by name
    headers,        # Injected by name
    request         # Injected by name
):
    category = path_params["category"]
    search_term = query_params.get("q", "")
    return {"category": category, "search": search_term}
```

The following table lists all injectable types and their corresponding reserved names:

| Type Annotation | Reserved Names | Detailed Description |
|-----------------|----------------|----------------------|
| Request | request, req, r | Complete request object |
| QueryParams | query_params | Parameters from URL query string |
| Headers | headers | HTTP request headers |
| PathParams | path_params | Dynamic parameters extracted from URL path |
| RequestBody | body | Raw request body (bytes or string) |
| RequestMethod | method | HTTP request method (e.g., "GET", "POST") |
| RequestURL | url | Object containing request URL information |
| FormData | form_data | Form fields from multipart/form-data |
| RequestFiles | files | Uploaded files from multipart/form-data |
| RequestIP | ip_addr | Client's IP address |
| RequestIdentity | identity | User identity information injected via authentication system |

### 2.3 Advanced URL Patterns and Validation

Robyn provides flexible URL pattern matching capabilities, supporting dynamic parameters, optional parameters, and wildcards to meet various complex routing requirements.

```python
# Simple dynamic parameter
@app.get("/users/:id")
def get_user(path_params):
    return {"user_id": path_params["id"]}

# Multiple dynamic parameters
@app.get("/users/:user_id/posts/:post_id")
def get_user_post(path_params):
    return {"user_id": path_params["user_id"], "post_id": path_params["post_id"]}

# Optional parameter with default value (slug is optional)
@app.get("/posts/:id/:slug?")
def get_post(path_params):
    slug = path_params.get("slug", f"post-{path_params['id']}")
    return {"id": path_params["id"], "slug": slug}

# Wildcard matching, captures the remainder of the path
@app.get("/files/*filepath")
def serve_file(path_params):
    return {"serving": path_params["filepath"]}
```

While Robyn does not have a built-in validator library, implementing parameter validation within route handlers is straightforward. Developers can validate parameters before business logic execution and throw `HTTPException` when validation fails to return a standard error response.

```python
import re
from robyn import HTTPException

@app.get("/users/:user_id")
def get_user_with_validation(path_params):
    user_id_str = path_params["user_id"]

    # Validate that user_id must be a positive integer
    if not user_id_str.isdigit():
        raise HTTPException(400, "user_id must be numeric")

    user_id = int(user_id_str)
    if user_id <= 0:
        raise HTTPException(400, "user_id must be positive")

    return {"user_id": user_id}

@app.get("/posts/:slug")
def get_post_by_slug(path_params):
    slug = path_params["slug"]

    # Validate that slug format must match specific regex
    if not re.match(r'^[a-z0-9-]+$', slug):
        raise HTTPException(400, "Invalid slug format")

    return {"slug": slug}
```

### 2.4 Route Organization and Optimization

**Route Order**

Robyn matches routes in the order they are registered. Therefore, route registration order is critical. More specific static routes must be registered before more generic dynamic routes, otherwise the generic route will match first and specific routes will never be reached.

**Good practice: Place specific routes first**
```python
@app.get("/users/profile")
def get_current_user_profile():
    return {"profile": "current_user"}

@app.get("/users/:id")
def get_user(path_params):
    return {"user_id": path_params["id"]}
```

**Wrong approach:**
```python
@app.get("/users/:id")
def get_user(path_params):
    ...
@app.get("/users/profile")  # This route will never be matched
def get_current_user_profile():
    ...
```

**SubRouters**

For large applications, using SubRouter is an effective way to organize and manage routes. It groups related routes and adds a unified prefix.

```python
from robyn import Robyn, SubRouter

app = Robyn(__file__)

# Create API v1 sub-router
api_v1 = SubRouter(__file__, prefix="/api/v1")

@api_v1.get("/users")
def list_users():
    return {"users": []}

@api_v1.post("/users")
def create_user():
    return {"status": "created"}

# Create admin sub-router
admin = SubRouter(__file__, prefix="/admin")

@admin.get("/dashboard")
def admin_dashboard():
    return {"dashboard": "admin"}

# Register sub-routers to main application instance
app.include_router(api_v1)
app.include_router(admin)
```

**SubRouter Middleware**

A powerful feature of SubRouter is the ability to uniformly apply middleware to all routes under it, which is very useful when implementing common functionality like authentication.

```python
from robyn import SubRouter, Request
from robyn.authentication import AuthenticationHandler, Identity
from typing import Optional

admin = SubRouter(__file__, prefix="/admin")

# Define an admin authentication handler
class AdminAuth(AuthenticationHandler):
    def authenticate(self, request: Request) -> Optional[Identity]:
        auth_header = request.headers.get("authorization", "")
        if not auth_header.startswith("Bearer "):
            return None
        token = auth_header[7:]  # Remove "Bearer "
        return self.validate_admin_token(token)

    def validate_admin_token(self, token: str) -> Optional[Identity]:
        # In production, should contain more complex token validation logic
        if token == "admin-secret-token":
            return Identity(claims={"role": "admin"})  # Authentication successful
        return None

# Apply authentication handler to all /admin prefixed routes
admin.add_auth_handler(AdminAuth())

@admin.get("/users")
def admin_users():
    return {"admin_users": ["user1", "user2"]}
```

---

## 3.0 Application Structure and Maintainability

### 3.1 Chapter Introduction

As application scale grows, maintaining code modularity, testability, and robustness becomes critical. A well-structured application is not only easier to maintain but also facilitates team collaboration. This chapter introduces Robyn's dependency injection, middleware, lifecycle events, and global exception handling mechanisms - core tools for building professional, maintainable applications.

### 3.2 Dependency Injection

Dependency injection is a powerful design pattern that allows object dependencies (such as database connections, configuration objects) to be injected from outside rather than created internally. Robyn provides two levels of dependency injection to accommodate different needs.

**Application-Level Dependency Injection**

Dependencies registered using `app.inject_global()` are globally available to all route handlers in the application. This is ideal for injecting shared resources like database connection pools and global configuration.

```python
from robyn import Robyn

app = Robyn(__file__)
GLOBAL_DB_CONNECTION = "GLOBAL_DB_CONNECTION_INSTANCE"
app.inject_global(DB_CONNECTION=GLOBAL_DB_CONNECTION)

@app.get("/global")
def handler_with_global_di(request, global_dependencies):
    db = global_dependencies["DB_CONNECTION"]
    # Use db ...
    return f"Accessed: {db}"
```

**Router-Level Dependency Injection**

Dependencies registered using `app.inject()` are only available to route handlers on the main application instance (app) and are not passed to sub-routers. This applies to dependencies relevant only to specific route groups.

```python
from robyn import Robyn

app = Robyn(__file__)
ROUTER_SPECIFIC_SERVICE = "ROUTER_SERVICE_INSTANCE"
app.inject(ROUTER_SERVICE=ROUTER_SPECIFIC_SERVICE)

@app.get("/router")
def handler_with_router_di(request, router_dependencies):
    service = router_dependencies["ROUTER_SERVICE"]
    # Use service ...
    return f"Accessed: {service}"
```

**Note:** `global_dependencies` and `router_dependencies` are reserved parameter names that must be used accurately in handler functions to successfully receive injected dependencies.

### 3.3 Middleware and Lifecycle Events

Middleware and lifecycle events provide the ability to execute code at key points in the request processing flow, making them ideal for implementing cross-cutting concerns like logging, authentication, and performance monitoring.

**Lifecycle Events**

Robyn allows registering functions that execute at application startup and shutdown, which is useful for initializing resources (like database connections) or performing cleanup tasks.

```python
# Register a function to execute on application startup
@app.startup_handler()
async def startup_handler():
    print("Application is starting up. Initializing resources...")
    # For example: establish database connection pool here
```

**Request Middleware**

Middleware executes before or after each request is processed.

- `@app.before_request`: Runs before route handler execution. Can modify incoming request objects, for example adding authentication information.
- `@app.after_request`: Runs after route handler execution. Can modify outgoing response objects, for example adding custom headers.

```python
import time
from robyn import Request, Response

# Execute before each request is processed
@app.before_request
async def before_middleware(request: Request):
    print("Before request middleware is running...")
    # Store start time on request object
    request.start_time = time.time()
    return request

# Execute after each request is processed
@app.after_request
def after_middleware(request: Request, response: Response):
    print("After request middleware is running...")
    # Calculate total processing time
    duration = time.time() - request.start_time
    # Add processing time to response headers
    response.headers["X-Response-Time-ms"] = f"{duration * 1000:.2f}"
    return response
```

### 3.4 Global Exception Handling

By default, uncaught exceptions cause the application to return a generic 500 error. To provide more friendly, consistent error responses and prevent sensitive information leakage, define a global exception handler.

Using the `@app.exception` decorator, register a function to handle uncaught exceptions thrown anywhere in the application. This handler receives the error object as a parameter and is responsible for returning a custom Response object.

```python
from robyn import Response

@app.exception
def handle_exception(error):
    # Detailed error information can be logged here
    print(f"An unexpected error occurred: {error}")
    # Return a uniformly formatted JSON error response
    return Response(
        status_code=500,
        headers={"Content-Type": "application/json"},
        description='{"error": "An internal server error occurred."}'
    )

@app.get("/error")
def trigger_error():
    # This exception will be caught by handle_exception above
    raise ValueError("This is a test error.")
```

---

## 4.0 Performance Optimization and Production-Grade Scaling

### 4.1 Chapter Introduction

Performance is one of the core design drivers of the Robyn framework. To fully leverage its potential in production environments, understanding and making good use of its scaling model and configuration options is essential. This chapter will explore Robyn's multi-process scaling model, key performance configuration parameters, and how to package and deploy Robyn applications for production through containerization technologies.

### 4.2 Core Scaling Model

Robyn employs a "shared-nothing multi-process model" to achieve linear scaling across CPU cores. The core idea of this model is to launch multiple completely independent Python processes, each with its own memory space and Global Interpreter Lock (GIL). This fundamentally eliminates GIL contention, allowing CPU-intensive tasks to truly execute in parallel across different cores.

Within each independent process, Robyn also starts multiple worker threads. These threads share the same process's memory space and are well-suited for handling I/O-intensive tasks. When a thread waits for network or disk I/O, the GIL is released, allowing other threads to execute tasks, thereby achieving efficient concurrency within a single process.

In multi-process environments, inter-process state sharing requires special handling to avoid data races. Use tools provided by Python's built-in multiprocessing module (such as Value or Queue) to safely share and modify state.

```python
import threading
import time
from multiprocessing import Value
from robyn import Robyn

app = Robyn(__file__)

# Use multiprocessing.Value to create a cross-process shared integer counter
count = Value("i", 0)

@app.get("/")
def index(request):
    # Safely increment the counter value on each request
    with count.get_lock():
        count.value += 1
    return f"Request count: {count.value}"

if __name__ == "__main__":
    # When starting the application, each process can access and modify the same count instance
    app.start()
```

### 4.3 Configuration and Deployment

**Scaling Configuration**

Through command-line flags, precisely control the number of processes and worker threads in a Robyn application to adapt to different workloads.

```bash
# Start an application with 4 processes, each with 2 worker threads
python app.py --processes 4 --workers 2
```

The following are recommended configuration guidelines for different types of applications:

- **CPU-intensive applications:**
  - Strategy: Maximize parallel computing capability.
  - Recommended configuration: processes equal to or close to CPU core count, workers set to 1.
  - Example: `--processes 8 --workers 1` (on an 8-core machine)

- **I/O-intensive applications:**
  - Strategy: Maximize concurrent I/O processing capability.
  - Recommended configuration: processes at half or all CPU cores, workers set to 2-4.
  - Example: `--processes 4 --workers 4` (on an 8-core machine)

- **Balanced applications:**
  - Strategy: Balance CPU and I/O load.
  - Recommended configuration: processes at half CPU core count, workers set to 2.
  - Example: `--processes 4 --workers 2` (on an 8-core machine)

**Timeout Configuration**

In high-concurrency scenarios, correctly configuring timeout parameters is critical for preventing resource exhaustion (such as "Too many open files" errors).

- `client_timeout`: Maximum time for client request processing (seconds).
- `keep_alive_timeout`: Time to keep idle connections alive (seconds).

These parameters can be configured directly in `app.start()`, or overridden via environment variables `ROBYN_CLIENT_TIMEOUT` and `ROBYN_KEEP_ALIVE_TIMEOUT`, the latter being more flexible in production deployments.

```python
# Configure timeout parameters in code
app.start(
    port=8080,
    client_timeout=30,      # Set client timeout to 30 seconds
    keep_alive_timeout=20   # Set keep-alive timeout to 20 seconds
)
```

**Production Deployment**

Using Docker for containerization is a best practice for modern web application production deployment. It provides a consistent, portable runtime environment. The following is a production-grade Dockerfile example for building a Robyn application image.

```dockerfile
# Use a lightweight Python image as base
FROM python:3.11-slim

# Install system dependencies, e.g., build tools
RUN apt-get update && apt-get install -y \
    build-essential \
    && rm -rf /var/lib/apt/lists/*

# Set working directory
WORKDIR /app

# Copy and install dependencies
COPY requirements.txt .
RUN pip install --no-cache-dir -r requirements.txt

# Copy application code
COPY . .

# Expose application port
EXPOSE 8080

# Configure health check to ensure container can be monitored
HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
  CMD curl -f http://localhost:8080/health || exit 1

# Container startup command: use --fast mode for optimized performance,
# and listen on all network interfaces
CMD ["python", "app.py", "--fast", "--host", "0.0.0.0", "--port", "8080"]
```

---

## 5.0 Data Processing and I/O Operations

### 5.1 Chapter Introduction

Modern web applications center on data interaction with users, including receiving user-uploaded files, processing form data, and presenting dynamically generated content to users. Robyn provides a comprehensive and intuitive API for handling these common I/O operations. This chapter details how to efficiently handle file uploads/downloads, parse form data, and leverage template engines for server-side rendering in Robyn.

### 5.2 File and Form Data Processing

**File Uploads**

Robyn supports two main file upload methods.

For non-MultiPart raw file stream uploads (e.g., via `curl --data-binary @file`), raw byte data can be read directly from `request.body`.

```python
@app.post("/upload/binary")
async def upload_binary(request):
    file_bytes = request.body
    with open('uploaded_file.bin', 'wb') as f:
        f.write(file_bytes)
    return {'message': 'success'}
```

For standard MultiPart form uploads (typically generated by browser forms or client libraries), file contents can be accessed through the `request.files` dictionary, where keys are the `name` attributes of input elements in the form.

```python
from robyn import Request

@app.post("/upload/multipart")
def upload_multipart(request: Request):
    # request.files is a dictionary containing uploaded file information
    files = request.files
    file_names = list(files.keys())
    # Files can be processed here, e.g., files['my_file'].read()
    return {"uploaded_file_names": file_names}
```

**Form Data**

When processing MultiPart forms, text fields other than files can be accessed via `request.form_data`.

```python
@app.post("/form")
async def handle_form(request):
    # request.form_data contains non-file fields from multipart forms
    form_data = request.form_data
    return form_data
```

**File Serving**

Robyn also provides convenient utilities for serving files and static resources to clients.

```python
from robyn import Robyn, serve_file
import os

app = Robyn(__file__)
current_dir = os.path.dirname(__file__)

# Serve a single file, e.g., download endpoint
@app.get("/download/report")
async def download_report(request):
    return serve_file("./reports/report.pdf")

# Serve entire static directory, e.g., frontend build output (React, Vue, etc.)
# Requesting /static/js/main.js will return build/js/main.js file
app.serve_directory(
    route="/static",
    directory_path=os.path.join(current_dir, "build"),
    index_file="index.html"  # Optional, for handling directory root path requests
)
```

### 5.3 Server-Side Template Rendering

Robyn supports server-side rendering of dynamic HTML pages through integration with the industry-standard Jinja2 template engine.

First, initialize a JinjaTemplate instance and specify the directory containing template files. Then, in route handlers, call the `render_template` method, passing the template filename and context data to be rendered.

```python
import os
import pathlib
from robyn.templating import JinjaTemplate

current_file_path = pathlib.Path(__file__).parent.resolve()
# Initialize template engine pointing to 'templates' directory
JINJA_TEMPLATE = JinjaTemplate(os.path.join(current_file_path, "templates"))

@app.get("/greeting")
def render_greeting():
    # Define context variables to pass to template
    context = {"framework": "Robyn", "templating_engine": "Jinja2"}
    # Render test.html template and return result
    return JINJA_TEMPLATE.render_template(template_name="test.html", **context)
```

The corresponding `templates/test.html` template file content:

```html
<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="utf-8">
    <title>Robyn Template</title>
</head>
<body>
    <h1>Hello {{ framework }}!</h1>
    <p>You're using {{ templating_engine }}.</p>
</body>
</html>
```

Additionally, Robyn's template system is extensible. By implementing the `TemplateInterface` interface, developers can integrate any preferred template engine.

```python
from robyn.templating import TemplateInterface

class CustomTemplate(TemplateInterface):
    def __init__(self, directory):
        # Initialize custom template engine
        pass

    def render_template(self, template_name, **kwargs):
        # Implement rendering logic
        return "<!-- Rendered by custom engine -->"
```

### 5.4 Redirection and Authentication

**Redirection**

Implementing URL redirection is straightforward - simply return a Response object with a 3xx status code (typically 307 temporary redirect) and specify the target URL in the Location header.

```python
from robyn import Response

@app.get("/old-url")
async def redirect_handler():
    return Response(
        status_code=307,
        headers={"Location": "/new-url"},
        description="Redirecting..."
    )

@app.get("/new-url")
def new_url_handler():
    return "Welcome to the new URL!"
```

**Authentication**

Robyn provides a built-in, pluggable authentication system. Developers need to create a class inheriting from `AuthenticationHandler` and implement the `authenticate` method. Then, register an instance using `app.configure_authentication`.

On routes requiring protection, simply add `auth_required=True` in the decorator. If authentication fails, Robyn automatically returns a 401 Unauthorized response.

```python
from robyn import Request, Identity
from robyn.authentication import AuthenticationHandler, BearerGetter
from typing import Optional

# Custom authentication handler
class BasicAuthHandler(AuthenticationHandler):
    def authenticate(self, request: Request) -> Optional[Identity]:
        # Use BearerGetter to extract token from Authorization header
        token = self.token_getter.get_token(request)
        # In production, should contain complex token validation logic
        if token == "valid_token":
            # Authentication successful, return Identity object containing user claims
            return Identity(claims={"user_id": 123, "role": "admin"})
        return None  # Authentication failed

# Configure and enable authentication system
app.configure_authentication(BasicAuthHandler(token_getter=BearerGetter()))

# This is a protected endpoint
@app.get("/protected", auth_required=True)
async def protected_route(request: Request):
    # If authentication successful, access identity information via request.identity
    identity = request.identity
    return f"Welcome, authenticated user! Your claims are: {identity.claims}"
```

---

## 6.0 Real-Time Communication: WebSockets and SSE

### 6.1 Chapter Introduction

When building modern interactive web applications, real-time communication capabilities are indispensable. Whether implementing instant chat, real-time notification push, or dynamically updated data dashboards, persistent communication channels between server and client are required. Robyn provides native support for two mainstream real-time communication technologies: WebSockets for bidirectional communication, and Server-Sent Events (SSE) for unidirectional data streams. This chapter details the usage and applicable scenarios of these two technologies.

### 6.2 WebSockets (Bidirectional Communication)

WebSockets provides a full-duplex communication protocol allowing server and client to send data bidirectionally in real-time after connection establishment. This makes it ideal for building chat applications, online games, and collaborative editing tools.

In Robyn, first create a WebSocket instance and bind it to a specific URL path. Then, define handlers for different events (such as connection establishment, message received, connection closed) using the `@websocket.on("event_name")` decorator.

```python
from robyn import Robyn, WebSocket

app = Robyn(__file__)
websocket = WebSocket(app, "/chat")

# Triggered when a new client connects
@websocket.on("connect")
def handle_connect():
    print("A new client has connected.")
    return "Welcome to the chat!"  # Send welcome message to newly connected client

# Triggered when server receives a message from client
@websocket.on("message")
def handle_message(ws, msg):
    print(f"Received message: {msg}")
    # Can broadcast message to all clients
    ws.sync_broadcast(f"New message: {msg}")

# Triggered when a client disconnects
@websocket.on("close")
def handle_close():
    print("A client has disconnected.")
```

Robyn provides multiple message sending mechanisms, including both synchronous and asynchronous versions to accommodate different needs.

**Send to specific client:**

```python
# Synchronously send to client with ID `id`
ws.sync_send_to(id, "This is a private message.")

# Asynchronously send to client with ID `id`
await ws.async_send_to(id, "This is an async private message.")
```

**Broadcast to all connected clients:**

```python
# Synchronously broadcast message
ws.sync_broadcast("This is a broadcast message to all clients.")

# Asynchronously broadcast message
await ws.async_broadcast("This is an async broadcast to all clients.")
```

Additionally, the server can actively close a connection with a specific client at any time by calling the `ws.close()` method.

### 6.3 Server-Sent Events (SSE) (Unidirectional Communication)

Server-Sent Events (SSE) is a lightweight, server-to-client unidirectional streaming communication technology. Based on standard HTTP protocol, it is ideal for scenarios where the server needs to continuously push updates to the client, such as news feeds, stock price updates, or real-time dashboard data.

To implement SSE in Robyn, the route handler needs to return an `SSEResponse` object. This object receives a generator function as a parameter, which continuously yields `SSEMessage` objects, thereby forming a data stream.

Using async generators is the best practice for implementing SSE, especially when executing async operations like database queries or API calls. This pattern allows the server to handle other tasks while waiting for I/O, maintaining high concurrency.

```python
import asyncio
import json
import time
from robyn import Robyn, SSEResponse, SSEMessage

app = Robyn(__file__)

@app.get("/crime-alerts")
async def stream_crime_alerts(request):

    # Define an async generator
    async def event_generator():
        for i in range(10):
            # Simulate async database query
            await asyncio.sleep(1)

            # Build data to send
            data = {
                "alert_id": i,
                "location": f"Gotham District {i}",
                "timestamp": time.time()
            }

            # Use yield to push an SSEMessage object
            yield SSEMessage(
                json.dumps(data),
                event="new_crime_alert",  # Custom event type
                id=str(i)  # Add event ID for client reconnection
            )

    return SSEResponse(event_generator())
```

### 6.4 Chapter Summary and Transition

WebSockets and SSE provide powerful and flexible solutions for building modern real-time applications, respectively meeting the different needs of bidirectional communication and unidirectional data flow. After mastering these real-time technologies, the next chapter will explore Robyn's most cutting-edge extension capabilities, learning how to elevate applications to a whole new level through direct Rust integration and built-in AI features.

---

## 7.0 Advanced Extensions and Integration

### 7.1 Chapter Introduction

This chapter represents the most technically advanced part of this guide, exploring Robyn framework's most powerful extension capabilities. Robyn's excellence lies not only in its own feature set but in providing developers pathways to break through Python's performance and functional boundaries. We will learn how to handle compute-intensive tasks by writing Rust code directly, integrate with Strawberry for GraphQL support, and leverage Robyn's built-in AI features to build intelligent applications.

### 7.2 Direct Rust Extensions

For extremely performance-critical compute-intensive tasks, Robyn allows developers to write functions directly in Rust and seamlessly call them from Python code. This provides the ultimate solution for optimizing application bottlenecks.

The following is a step-by-step guide for integrating Rust functions in Robyn projects:

1. **Create Rust file** - Use Robyn CLI command to quickly generate a Rust file containing necessary templates.
2. **Write Rust code** - Open the generated `hello_world.rs` file. The special comment `// rustimport:pyo3` tells Robyn that the pyo3 dependency needs to be included at compile time. Use the `#[pyfunction]` macro to expose Rust functions to Python.
3. **Call from Python** - Now, import and call this Rust function just like a normal Python module.
4. **Run application** - When starting the application, use the `--compile-rust-path "."` flag to tell Robyn to compile Rust files in the current directory. To improve development experience, also use the `--dev` flag, so the application automatically recompiles and reloads when Rust code is modified.

### 7.3 GraphQL Support

Robyn provides support for building GraphQL APIs through integration with the popular strawberry-graphql library.

The following is a complete example implementing a simple GraphQL API:

```python
import strawberry
from robyn import Robyn, jsonify

# 1. Define Strawberry types
@strawberry.type
class User:
   name: str

@strawberry.type
class Query:
   @strawberry.field
   def user(self) -> User:
       return User(name="Hello")

# 2. Create GraphQL Schema
schema = strawberry.Schema(Query)

app = Robyn(__file__)

# 3. Use GET route to serve GraphiQL IDE
# const=True optimizes performance because the IDE page is static
@app.get("/", const=True)
async def graphiql_ide():
   return strawberry.utils.graphiql.get_graphiql_html()

# 4. Use POST route to handle GraphQL queries
@app.post("/")
async def post(request):
   body = request.json()
   query = body["query"]
   variables = body.get("variables", None)

   # Execute query
   data = await schema.execute(
       query,
       variable_values=variables,
   )

   # Return result
   return jsonify({
       "data": data.data,
       **({"errors": data.errors} if data.errors else {}),
   })

if __name__ == "__main__":
    app.start(port=8080)
```

This implementation provides an interactive GraphiQL interface through a GET endpoint and receives and executes GraphQL queries through a POST endpoint, fully supporting the basic GraphQL workflow.

### 7.4 Built-in AI Features

**AI Agents and Memory System**

Robyn includes a built-in AI module that simplifies building AI applications with conversation memory and context awareness capabilities.

The following is a quick start example showing how to create a simple chatbot endpoint:

```python
from robyn import Robyn
from robyn.ai import agent, memory

app = Robyn(__file__)

# 1. Create a memory instance for storing conversation history
mem = memory(provider="inmemory", user_id="user123")

# 2. Create an AI agent and associate memory instance
chat_agent = agent(runner="simple", memory=mem)

@app.get("/chat")
async def chat_endpoint(request):
   query = request.query_params.get("q", "")
   if not query:
       return {"error": "Query required"}

   # 3. Run agent, history=True automatically loads and updates conversation history
   result = await chat_agent.run(query, history=True)
   return result
```

**Model Context Protocol (MCP)**

The Model Context Protocol (MCP) is an experimental feature that allows AI applications (such as Claude Desktop) to securely connect to and interact with your Robyn application, accessing resources, tools, and prompts defined by the application. It transforms an abstract AI model into a powerful development assistant capable of understanding your project context and executing tasks. For example, you can issue the following natural language commands to an AI assistant connected to your Robyn application:

- "What files are in my projects directory?"
- "Show my recent git commit history."
- "Create a note for today's standup meeting."
- "Which processes are using the most CPU?"
- "Add a task to review the quarterly report."

Through simple decorators, you can expose application functions to AI models:

```python
from robyn import Robyn

app = Robyn(__file__)

# Register a resource that AI can read via URI
@app.mcp.resource("user://{user_id}/profile")
def user_profile(user_id: str) -> str:
    return f"Profile for user {user_id}"

# Register a tool that AI can execute
@app.mcp.tool()
def greet(name: str, formal: bool = False) -> str:
    if formal:
        return f"Good day, {name}."
    return f"Hi {name}!"

# Register a prompt that AI can use to build more complex instructions
@app.mcp.prompt()
def code_review(code: str) -> str:
    return f"Please review this code: {code}"
```

### 7.5 Chapter Summary and Transition

These advanced extension capabilities - from Rust's performance injection to GraphQL's flexible querying, to AI's intelligent integration - transform Robyn from a mere web framework into an extremely powerful application platform capable of handling various complex and cutting-edge application scenarios. After exploring these powerful extension features, the final chapter will discuss how to refine development workflows and final production deployment.

---

## 8.0 Development and Deployment Workflows

### 8.1 Chapter Introduction

A complete software development cycle encompasses not just code writing, but also automated API documentation generation, efficient development debugging, and standardized production deployment. This chapter introduces how to leverage Robyn's built-in OpenAPI functionality to automatically generate interactive API documentation, and reviews best practices and common configurations for running applications in development and production environments.

### 8.2 Automatic OpenAPI Documentation Generation

Robyn supports the OpenAPI specification out of the box and can automatically generate documentation for your API. By default, after application startup, documentation can be accessed through the following two endpoints:

- `/docs`: Provides an interactive Swagger UI interface.
- `/openapi.json`: Provides the raw OpenAPI 3.0 specification JSON file.

You can easily customize documentation metadata such as title, description, and version information by passing an OpenAPI configuration object to the `Robyn()` constructor.

```python
from robyn import Robyn
from robyn.openapi import OpenAPI, OpenAPIInfo, Contact, License

app = Robyn(
    file_object=__file__,
    openapi=OpenAPI(
        info=OpenAPIInfo(
            title="My Sample App API",
            description="This is the official documentation for My Sample App.",
            version="1.2.0",
            contact=Contact(
                name="API Support",
                url="https://example.com/support",
                email="support@example.com",
            ),
            license=License(
                name="BSD 2.0",
                url="https://opensource.org/license/bsd-2-clause",
            ),
        )
    ),
)
```

Furthermore, Robyn can automatically generate schemas for request parameters and request/response bodies in the OpenAPI specification by analyzing type hints of route handler parameters. This greatly reduces the manual documentation workload. Simply define subclasses of `QueryParams` and `Body` and use them as type annotations in handler function signatures.

```python
from robyn.robyn import QueryParams
from robyn.types import Body, JSONResponse

# Define query parameter structure
class GetRequestParams(QueryParams):
    appointment_id: str
    year: int

# Define POST request body structure
class CreateItemBody(Body):
    name: str
    price: float

# Define response body structure
class CreateResponse(JSONResponse):
    success: bool
    items_changed: int

@app.get("/api/v1/items")
async def get_items(query_params: GetRequestParams):
    """Get items based on query params"""
    # Robyn automatically generates query parameters section in OpenAPI docs based on GetRequestParams
    return {"id": query_params.appointment_id, "year": query_params.year}

@app.post("/api/v1/items")
def create_item(body: CreateItemBody) -> CreateResponse:
    """Create a new item"""
    # Robyn automatically generates schemas for request body and response body
    return CreateResponse(success=True, items_changed=1)
```

### 8.3 Development and Execution

Robyn provides a range of command-line options to accommodate different runtime environments and requirements.

The following table summarizes the most commonly used and critical command-line flags:

| Flag | Description |
|------|-------------|
| `--dev` | Development mode. In this mode, Robyn monitors project file changes and automatically reloads the server when files are modified, greatly improving development efficiency. |
| `--fast` | Production mode. This flag automatically sets optimized process and worker thread counts for the current environment and is the recommended option for production deployment. |
| `--processes N` | Manually specify the number of processes to start. Used for multi-core scaling, N is an integer. |
| `--workers N` | Manually specify the number of worker threads per process. Used to increase I/O concurrency, N is an integer. |
| `--disable-openapi` | If API documentation is not needed, this flag can disable OpenAPI documentation generation, saving some startup time and memory. |

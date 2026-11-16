use serde_json::{json, Value};

pub fn spec() -> Value {
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "TuiAi Local API",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "Local TuiAi agent API plus an OpenAI-compatible facade. Bearer authentication is required for every endpoint except health."
        },
        "servers": [
            {"url": "http://127.0.0.1:8787", "description": "Local TuiAi daemon"}
        ],
        "security": [{"bearerAuth": []}],
        "components": {
            "securitySchemes": {
                "bearerAuth": {
                    "type": "http",
                    "scheme": "bearer"
                }
            },
            "responses": {
                "Unauthorized": {
                    "description": "Missing or invalid bearer token",
                    "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Error"}}}
                },
                "BadRequest": {
                    "description": "Invalid request",
                    "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Error"}}}
                }
            },
            "schemas": {
                "Error": {
                    "type": "object",
                    "properties": {
                        "error": {
                            "type": "object",
                            "properties": {
                                "message": {"type": "string"},
                                "type": {"type": "string"},
                                "code": {"type": "string"},
                                "param": {"type": ["string", "null"]}
                            },
                            "required": ["message", "type", "code"]
                        }
                    },
                    "required": ["error"]
                },
                "ChatRequest": {
                    "type": "object",
                    "required": ["prompt"],
                    "properties": {
                        "prompt": {"type": "string"},
                        "session": {"type": ["string", "null"]},
                        "build": {"type": ["boolean", "null"]},
                        "model": {"type": ["string", "null"]},
                        "auto_approve": {"type": ["boolean", "null"]},
                        "resume": {"type": ["boolean", "null"]},
                        "system": {"type": ["string", "null"]},
                        "tools": {"type": ["boolean", "null"], "description": "Set false for plain generation."},
                        "temperature": {"type": ["number", "null"]},
                        "max_tokens": {"type": ["integer", "null"]},
                        "max_completion_tokens": {"type": ["integer", "null"]},
                        "stateless": {"type": ["boolean", "null"]},
                        "stream": {"type": ["boolean", "null"]}
                    }
                },
                "Status": {
                    "type": "object",
                    "properties": {
                        "ok": {"type": "boolean"},
                        "service": {"type": "string"},
                        "version": {"type": "string"},
                        "api_version": {"type": "string"},
                        "backend": {"type": "string"},
                        "kind": {"type": "string"},
                        "model": {"type": "string"},
                        "locality": {"type": "string", "enum": ["local", "cloud"]},
                        "context_window": {"type": "integer"},
                        "tools_enabled": {"type": "boolean"},
                        "plan_tools_available": {"type": "boolean"},
                        "stream": {"type": "boolean"}
                    }
                }
            }
        },
        "paths": {
            "/health": {
                "get": {
                    "operationId": "health",
                    "security": [],
                    "responses": {"200": {"description": "Daemon is alive"}}
                }
            },
            "/api/v1/status": {
                "get": {
                    "operationId": "status",
                    "responses": {
                        "200": {
                            "description": "Active provider metadata",
                            "content": {"application/json": {"schema": {"$ref": "#/components/schemas/Status"}}}
                        },
                        "401": {"$ref": "#/components/responses/Unauthorized"}
                    }
                }
            },
            "/api/v1/capabilities": {
                "get": {
                    "operationId": "capabilities",
                    "responses": {"200": {"description": "Supported features and API surfaces"}}
                }
            },
            "/api/v1/models": {
                "get": {
                    "operationId": "nativeModels",
                    "responses": {"200": {"description": "Models with provider metadata"}}
                }
            },
            "/api/v1/chat": {
                "post": {
                    "operationId": "nativeChat",
                    "requestBody": {
                        "required": true,
                        "content": {"application/json": {"schema": {"$ref": "#/components/schemas/ChatRequest"}}}
                    },
                    "responses": {
                        "200": {
                            "description": "SSE agent events, or JSON when stream=false",
                            "content": {
                                "text/event-stream": {"schema": {"type": "string"}},
                                "application/json": {"type": "object"}
                            }
                        },
                        "400": {"$ref": "#/components/responses/BadRequest"},
                        "401": {"$ref": "#/components/responses/Unauthorized"}
                    }
                }
            },
            "/api/v1/cancel/{id}": {
                "post": {
                    "operationId": "cancelChat",
                    "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "integer"}}],
                    "responses": {
                        "200": {"description": "Cancellation requested"},
                        "404": {"description": "Chat is not running"}
                    }
                }
            },
            "/api/v1/sessions": {
                "get": {
                    "operationId": "listSessions",
                    "responses": {"200": {"description": "Recent sessions"}}
                }
            },
            "/api/v1/sessions/{id}": {
                "delete": {
                    "operationId": "deleteSession",
                    "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
                    "responses": {
                        "200": {"description": "Session deleted"},
                        "404": {"description": "Session not found"}
                    }
                }
            },
            "/api/v1/approvals": {
                "get": {
                    "operationId": "listApprovals",
                    "responses": {"200": {"description": "Recent approval audit records"}}
                }
            },
            "/api/v1/confirm/{id}": {
                "post": {
                    "operationId": "confirm",
                    "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "integer"}}],
                    "requestBody": {
                        "required": true,
                        "content": {"application/json": {"schema": {
                            "type": "object",
                            "required": ["approved"],
                            "properties": {"approved": {"type": "boolean"}}
                        }}}
                    },
                    "responses": {"200": {"description": "Decision recorded"}}
                }
            },
            "/v1/models": {
                "get": {
                    "operationId": "openaiModels",
                    "responses": {"200": {"description": "OpenAI-compatible model list"}}
                }
            },
            "/v1/chat/completions": {
                "post": {
                    "operationId": "openaiChatCompletions",
                    "requestBody": {
                        "required": true,
                        "content": {"application/json": {"schema": {"type": "object"}}}
                    },
                    "responses": {
                        "200": {
                            "description": "OpenAI-compatible completion or SSE chunk stream",
                            "content": {
                                "application/json": {"schema": {"type": "object"}},
                                "text/event-stream": {"schema": {"type": "string"}}
                            }
                        },
                        "400": {"$ref": "#/components/responses/BadRequest"},
                        "401": {"$ref": "#/components/responses/Unauthorized"}
                    }
                }
            }
        }
    })
}

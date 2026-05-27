"""
Google ADK (Agent Development Kit) integration via A2A protocol.

Demonstrates how to use Skreaver's A2A client to communicate with
a Google ADK agent. ADK agents expose the A2A protocol at their
HTTP endpoint, making them compatible with any A2A client.

ADK serves:
  - Agent card at GET /.well-known/agent.json (or /agent-card)
  - Task operations at POST / (JSON-RPC style A2A messages)
  - Streaming via SSE for real-time task updates

Usage:
    # Start an ADK agent first (see ADK docs)
    python adk_a2a_example.py

Requirements:
    pip install skreaver
    # ADK agent running at http://localhost:8080
"""

import asyncio

from skreaver import A2aClient, TaskStatus
from skreaver.a2a import AgentCard, AgentSkill, Message, Part


async def discover_agent(client: A2aClient) -> None:
    """Fetch and display the ADK agent's capabilities."""
    print("--- Agent Discovery ---")

    card = await client.get_agent_card()
    print(f"Agent: {card.name}")

    if card.description:
        print(f"Description: {card.description}")

    if card.supports_streaming():
        print("Streaming: supported")
    else:
        print("Streaming: not supported")

    print()


async def simple_message(client: A2aClient) -> None:
    """Send a simple text message and wait for completion."""
    print("--- Simple Message ---")

    task = await client.send_message("What is the A2A protocol?")
    print(f"Task ID: {task.id}")
    print(f"Status: {task.status}")

    # Poll until the task reaches a terminal state
    if not task.is_terminal():
        task = await client.wait_for_task(
            task.id,
            poll_interval_ms=2000,
            timeout_ms=60000,
        )

    print(f"Final status: {task.status}")

    # Extract the agent's response text
    task_dict = task.to_dict()
    for msg in task_dict.get("messages", []):
        if msg.get("role") == "agent":
            for part in msg.get("parts", []):
                if part.get("type") == "text":
                    print(f"Response: {part['text'][:200]}")
                    break

    print()


async def multi_turn_conversation(client: A2aClient) -> None:
    """Demonstrate multi-turn conversation using task continuation."""
    print("--- Multi-Turn Conversation ---")

    # First turn
    task = await client.send_message("Tell me about Rust programming")
    if not task.is_terminal():
        task = await client.wait_for_task(task.id, timeout_ms=30000)
    print(f"Turn 1 status: {task.status}")

    # Second turn — continue the same task/context
    task = await client.continue_task(task.id, "How does it compare to Go?")
    if not task.is_terminal():
        task = await client.wait_for_task(task.id, timeout_ms=30000)
    print(f"Turn 2 status: {task.status}")

    print()


async def authenticated_agent(base_url: str, token: str) -> None:
    """Connect to an ADK agent that requires authentication."""
    print("--- Authenticated Agent ---")

    client = A2aClient(base_url)
    client = client.with_bearer_token(token)

    card = await client.get_agent_card()
    print(f"Authenticated as: connected to {card.name}")

    task = await client.send_message("Summarize my recent activity")
    if not task.is_terminal():
        task = await client.wait_for_task(task.id, timeout_ms=30000)
    print(f"Status: {task.status}")

    print()


async def main() -> None:
    # Default ADK agent URL (adjust to your setup)
    adk_url = "http://localhost:8080"

    print(f"Connecting to ADK agent at {adk_url}")
    print()

    client = A2aClient(adk_url)

    # Uncomment the sections below when an ADK agent is running:

    # await discover_agent(client)
    # await simple_message(client)
    # await multi_turn_conversation(client)

    # For authenticated ADK agents:
    # await authenticated_agent(adk_url, "your-bearer-token")

    # --- ADK Agent Setup Reference ---
    #
    # To run an ADK agent locally:
    #
    #   pip install google-adk
    #
    #   # Create agent.py:
    #   from google.adk import Agent
    #
    #   agent = Agent(
    #       name="my-agent",
    #       model="gemini-2.0-flash",
    #       instruction="You are a helpful assistant.",
    #   )
    #
    #   # Run the agent with A2A support:
    #   adk api_server --port 8080
    #
    # The ADK agent will serve:
    #   - Agent card: GET http://localhost:8080/.well-known/agent.json
    #   - A2A tasks: POST http://localhost:8080/
    #   - SSE streaming: supported via A2A protocol

    print("ADK A2A example ready.")
    print("Uncomment the function calls above after starting an ADK agent.")
    print()
    print("Skreaver A2A client methods:")
    print(f"  client = A2aClient('{adk_url}')")
    print("  card = await client.get_agent_card()")
    print("  task = await client.send_message('Hello!')")
    print("  task = await client.wait_for_task(task.id)")
    print("  task = await client.continue_task(task.id, 'Follow up')")
    print("  task = await client.cancel_task(task.id)")


if __name__ == "__main__":
    asyncio.run(main())
